//! Semantic `.vdz` diff and automatic HMI Markdown documentation export.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::Cursor;
use std::path::Path;

use cfb::CompoundFile;
use serde::{Deserialize, Serialize};
use vijeo_core::{
    ActionInfo, IoDriverConfig, IoEquipmentConfig, PanelObject, TargetConfig, VariableInfo, VijeoError, VijeoResult,
};

use crate::actions::{self, ExtractedScript, PanelIdRef};
use crate::catalog::Catalog;
use crate::langdb::{self, LangTable};
use crate::screens::{self, ScreenFile};
use crate::swx::{self, Eth2Config, ScanGroupConfig};
use crate::tagdb::{AlarmInfo, NumericAlarmType, TagDb};
use crate::usage;
use crate::vdz_validate::{self, DiagnosticSeverity, ValidateOptions};

type Cfb = CompoundFile<Cursor<Vec<u8>>>;

fn default_true() -> bool {
    true
}

fn open_project_cfb(path: &Path) -> VijeoResult<Cfb> {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("swxcf")) {
        swx::open_swx(path)
    } else {
        swx::open_vdz(path)
    }
}

fn label_from_path(path: &Path) -> String {
    path.display().to_string()
}

fn project_name_from_path(path: &Path) -> String {
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("swxcf")) {
        if let Ok(name) = swx::project_name(path) {
            return name;
        }
    }
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Project")
        .to_owned()
}

// ===============================================================================================================
// 1. Semantic `.vdz` Diff types
// ===============================================================================================================

/// Options controlling semantic `.vdz` comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffOptions {
    /// Optional target name filter (case-insensitive).
    #[serde(default)]
    pub target: Option<String>,
    /// Compare graphical objects inside each screen (`true` by default).
    #[serde(default = "default_true")]
    pub include_objects: bool,
    /// Compare global/panel actions and extracted scripts (`true` by default).
    #[serde(default = "default_true")]
    pub include_scripts: bool,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self { target: None, include_objects: true, include_scripts: true }
    }
}

/// A single field-level change (`before` -> `after`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldChange {
    pub field: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// Summary counters for a `.vdz` diff report.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffSummary {
    pub targets_added: usize,
    pub targets_removed: usize,
    pub targets_modified: usize,
    pub config_changes: usize,
    pub variables_added: usize,
    pub variables_removed: usize,
    pub variables_modified: usize,
    pub screens_added: usize,
    pub screens_removed: usize,
    pub screens_modified: usize,
    pub objects_added: usize,
    pub objects_removed: usize,
    pub objects_modified: usize,
    pub actions_added: usize,
    pub actions_removed: usize,
    pub actions_modified: usize,
    pub scripts_changed: usize,
}

/// Top-level semantic diff report between two `.vdz` / `.SwxCF` projects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VdzDiffReport {
    pub path_a: String,
    pub path_b: String,
    pub identical: bool,
    pub summary: DiffSummary,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets_added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets_removed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_diffs: Vec<TargetDiff>,
}

/// Changes in a scan group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanGroupDiff {
    pub scan_group: String,
    pub changes: Vec<FieldChange>,
}

/// Changes in an I/O equipment entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EquipmentDiff {
    pub equipment: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<FieldChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scan_groups_added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scan_groups_removed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scan_group_diffs: Vec<ScanGroupDiff>,
}

impl EquipmentDiff {
    fn is_empty(&self) -> bool {
        self.changes.is_empty()
            && self.scan_groups_added.is_empty()
            && self.scan_groups_removed.is_empty()
            && self.scan_group_diffs.is_empty()
    }

    fn change_count(&self) -> usize {
        self.changes.len()
            + self.scan_groups_added.len()
            + self.scan_groups_removed.len()
            + self.scan_group_diffs.iter().map(|s| s.changes.len()).sum::<usize>()
    }
}

/// Changes in an I/O driver entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverDiff {
    pub driver: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<FieldChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equipment_added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equipment_removed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equipment_diffs: Vec<EquipmentDiff>,
}

impl DriverDiff {
    fn is_empty(&self) -> bool {
        self.changes.is_empty()
            && self.equipment_added.is_empty()
            && self.equipment_removed.is_empty()
            && self.equipment_diffs.is_empty()
    }

    fn change_count(&self) -> usize {
        self.changes.len()
            + self.equipment_added.len()
            + self.equipment_removed.len()
            + self.equipment_diffs.iter().map(EquipmentDiff::change_count).sum::<usize>()
    }
}

/// Configuration changes for a target (download IP/mask/gw, ETH2, drivers, equipment, scan groups).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigDiff {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_changes: Vec<FieldChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drivers_added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drivers_removed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub driver_diffs: Vec<DriverDiff>,
}

impl ConfigDiff {
    pub fn is_empty(&self) -> bool {
        self.target_changes.is_empty()
            && self.drivers_added.is_empty()
            && self.drivers_removed.is_empty()
            && self.driver_diffs.is_empty()
    }

    pub fn change_count(&self) -> usize {
        self.target_changes.len()
            + self.drivers_added.len()
            + self.drivers_removed.len()
            + self.driver_diffs.iter().map(DriverDiff::change_count).sum::<usize>()
    }
}

/// Compact summary of an added or removed variable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariableSummary {
    pub name: String,
    pub data_type: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scan_group: Option<String>,
}

impl VariableSummary {
    fn from_info(v: &VariableInfo) -> Self {
        Self {
            name: v.name.clone(),
            data_type: v.data_type.clone(),
            source: v.source.clone(),
            address: v.address.clone(),
            scan_group: v.extra.get("ScanGroup").cloned(),
        }
    }
}

/// Field-level diff of a modified variable (including alarm properties).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariableDiff {
    pub name: String,
    pub changes: Vec<FieldChange>,
}

/// Compact summary of an added or removed screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenSummary {
    pub group: String,
    pub path: String,
    pub id: u32,
    pub objects: usize,
}

impl ScreenSummary {
    fn from_screen(s: &ScreenFile) -> Self {
        Self { group: s.group.to_owned(), path: s.path(), id: s.id, objects: s.objects }
    }
}

/// Compact summary of an added or removed panel object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectSummary {
    pub path: String,
    pub kind: String,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

impl ObjectSummary {
    fn from_obj(o: &PanelObject) -> Self {
        Self { path: o.path.clone(), kind: o.kind.clone(), left: o.left, top: o.top, width: o.width, height: o.height }
    }
}

/// Diff of a modified graphical object on a screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectDiff {
    pub path: String,
    pub kind: String,
    pub moved: bool,
    pub resized: bool,
    pub changes: Vec<FieldChange>,
}

/// Compact summary of an added or removed action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
    pub trigger: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

impl ActionSummary {
    fn from_info(a: &ActionInfo) -> Self {
        Self { index: a.index, trigger: a.trigger.clone(), description: a.description.clone(), kind: a.kind.clone() }
    }
}

/// Field-level diff of a modified action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionDiff {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
    pub trigger: String,
    pub changes: Vec<FieldChange>,
}

/// Change status of an extracted script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptChangeKind {
    Added,
    Removed,
    Modified,
}

/// Diff of an extracted script (global action, panel action, or switch action).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptDiff {
    pub location: String,
    pub status: ScriptChangeKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// Diff of a single screen present in both projects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenDiff {
    pub group: String,
    pub path: String,
    pub id_a: u32,
    pub id_b: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub metadata_changes: Vec<FieldChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects_added: Vec<ObjectSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects_removed: Vec<ObjectSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects_modified: Vec<ObjectDiff>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions_added: Vec<ActionSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions_removed: Vec<ActionSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions_modified: Vec<ActionDiff>,
}

impl ScreenDiff {
    fn is_empty(&self) -> bool {
        self.metadata_changes.is_empty()
            && self.objects_added.is_empty()
            && self.objects_removed.is_empty()
            && self.objects_modified.is_empty()
            && self.actions_added.is_empty()
            && self.actions_removed.is_empty()
            && self.actions_modified.is_empty()
    }
}

/// Complete semantic diff for a single target present in both projects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetDiff {
    pub target: String,
    pub identical: bool,
    pub config: ConfigDiff,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variables_added: Vec<VariableSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variables_removed: Vec<VariableSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variables_modified: Vec<VariableDiff>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub screens_added: Vec<ScreenSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub screens_removed: Vec<ScreenSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub screen_diffs: Vec<ScreenDiff>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub global_actions_added: Vec<ActionSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub global_actions_removed: Vec<ActionSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub global_actions_modified: Vec<ActionDiff>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub script_diffs: Vec<ScriptDiff>,
}

// ===============================================================================================================
// 2. Semantic `.vdz` Diff implementation
// ===============================================================================================================

/// Snapshot of a single target loaded from a CFB archive for diffing.
struct TargetSnapshot {
    alarm_settings: BTreeMap<String, String>,
    config: TargetConfig,
    eth2: Option<Eth2Config>,
    scan_groups: BTreeMap<(String, String), Vec<ScanGroupConfig>>,
    variables: Vec<VariableInfo>,
    screens: Vec<ScreenFile>,
    screen_objects: BTreeMap<(String, String), Vec<PanelObject>>,
    screen_actions: BTreeMap<(String, String), Vec<ActionInfo>>,
    global_actions: Vec<ActionInfo>,
    scripts: Vec<ExtractedScript>,
}

fn load_tagdb(cfb: &mut Cfb) -> Option<TagDb> {
    let t = swx::stream(cfb, "/Services/TagDatabase")?;
    let ns = swx::stream(cfb, "/Services/NameServer")?;
    TagDb::parse(t, ns).ok()
}

// Keep presentation fields private to the comparison snapshot. They are not
// editable SmartObject properties in the public panel_objects response.
fn snapshot_colors(n: &crate::objects::Node, obj: &mut PanelObject) {
    use crate::widgets::shapes::{Color, Line, Rectangle, Text};
    let mut add = |name: &str, c: Color, transparent: u32| {
        let value = if transparent != 0 || c.is_transparent() {
            "transparent".into()
        } else {
            format!("{:02X}{:02X}{:02X}", c.r(), c.g(), c.b())
        };
        obj.properties.push(vijeo_core::SmartProperty {
            name: name.into(), kind: "color".into(), value, label: None, options: vec![],
        });
    };
    match obj.kind.as_str() {
        "Text" => {
            if let Ok(t) = Text::parse(n.class_data()) {
                add("text_color", t.text_color, t.text_trans);
                add("background_color", t.back_color, t.back_trans);
                add("line_color", t.line_color, t.line_trans);
            }
        }
        "Rectangle" => {
            if let Ok(r) = Rectangle::parse(n.class_data()) {
                add("fill_color", r.fore_color, r.fore_trans);
                add("line_color", r.line_color, r.line_trans);
            }
        }
        "Line" => {
            if let Ok(l) = Line::parse(n.class_data()) {
                add("line_color", l.line_color, l.line_trans);
            }
        }
        _ => {}
    }
    for ((_, child), o) in n.children().iter().zip(&mut obj.children) {
        snapshot_colors(child, o);
    }
}

fn snapshot_object(n: &crate::objects::Node, lang: Option<&LangTable>) -> PanelObject {
    let mut obj = screens::node_to_panel_object(n, "", lang, &[]);
    snapshot_colors(n, &mut obj);
    obj
}

fn load_target_snapshot(
    cfb: &mut Cfb,
    target_idx: usize,
    cfg: &TargetConfig,
    all_streams: &[(String, Vec<u8>)],
    tag_db: &mut Option<TagDb>,
    include_objects: bool,
    include_scripts: bool,
) -> TargetSnapshot {
    let eth2 = swx::read_eth2(cfb, &cfg.storage);

    let mut scan_groups = BTreeMap::new();
    for drv in &cfg.drivers {
        for eq in &drv.equipment {
            if let Ok(sgs) = swx::read_scan_groups(cfb, &cfg.storage, &drv.storage, &eq.storage) {
                scan_groups.insert((drv.name.to_ascii_lowercase(), eq.name.to_ascii_lowercase()), sgs);
            }
        }
    }

    let prefix = format!("/Targets/{}/", cfg.storage);
    let stream_map: BTreeMap<String, Vec<u8>> = all_streams
        .iter()
        .filter(|(p, _)| p.starts_with(&prefix))
        .cloned()
        .collect();

    let lang: Option<LangTable> = langdb::load(cfb, target_idx).and_then(|(_, r)| r.ok());

    let variables = if let Some(db) = tag_db.as_mut() {
        if target_idx < db.targets && db.select(target_idx).is_ok() {
            if let Some(ref lt) = lang {
                db.messages = lt.texts();
            }
            db.variables(&cfg.name, true, false)
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let screen_list = screens::screens(&stream_map);
    let mut screen_objects = BTreeMap::new();
    let mut screen_actions = BTreeMap::new();

    for s in &screen_list {
        let key = (s.group.to_owned(), s.path());
        if include_objects {
            if let Some(go) = stream_map.get(&format!("{}/GraphicalObject", s.dir)) {
                if let Ok(panel) = crate::objects::PanelObjects::parse_fast(go) {
                    let objs = panel.objects.iter().map(|(_, n)| snapshot_object(n, lang.as_ref())).collect();
                    screen_objects.insert(key.clone(), objs);
                }
            }
        }
        if include_scripts {
            let acts: Vec<ActionInfo> = actions::panel_actions_raw(&stream_map, &s.dir)
                .unwrap_or_default()
                .iter()
                .map(|a| actions::to_action_info(&cfg.name, a))
                .collect();
            if !acts.is_empty() {
                screen_actions.insert(key, acts);
            }
        }
    }

    let global_actions = if include_scripts {
        actions::global_actions(&stream_map, &cfg.name).unwrap_or_default()
    } else {
        Vec::new()
    };

    let scripts = if include_scripts {
        actions::extract_scripts(&stream_map)
    } else {
        Vec::new()
    };

    let mut alarm_settings = BTreeMap::new();
    if let Ok(Some(value)) = crate::tagdb::read_alarm_backup(cfb, target_idx) {
        alarm_settings.insert("alarms.backup_alarm_group".to_owned(), value.to_string());
    }
    if let Ok(groups) = crate::tagdb::read_alarm_groups(cfb, target_idx) {
        for g in groups {
            let key = format!("alarms.{}", g.name);
            for (field, count) in [("history_records", g.history_records), ("log_records", g.log_records)] {
                alarm_settings.insert(format!("{key}.{field}"), count.map_or_else(|| "disabled".to_owned(), |n| n.to_string()));
            }
            alarm_settings.insert(format!("{key}.save_to_file"), g.save_to_file.to_string());
        }
    }
    TargetSnapshot {
        alarm_settings,
        config: cfg.clone(),
        eth2,
        scan_groups,
        variables,
        screens: screen_list,
        screen_objects,
        screen_actions,
        global_actions,
        scripts,
    }
}

fn push_opt_change(out: &mut Vec<FieldChange>, field: &str, a: &Option<String>, b: &Option<String>) {
    if a != b {
        out.push(FieldChange { field: field.to_owned(), before: a.clone(), after: b.clone() });
    }
}

fn push_str_change(out: &mut Vec<FieldChange>, field: &str, a: &str, b: &str) {
    if a != b {
        out.push(FieldChange {
            field: field.to_owned(),
            before: (!a.is_empty()).then(|| a.to_owned()),
            after: (!b.is_empty()).then(|| b.to_owned()),
        });
    }
}

fn diff_scan_groups(a: &[ScanGroupConfig], b: &[ScanGroupConfig]) -> (Vec<String>, Vec<String>, Vec<ScanGroupDiff>) {
    let map_a: BTreeMap<String, &ScanGroupConfig> = a.iter().map(|s| (s.name.to_ascii_lowercase(), s)).collect();
    let map_b: BTreeMap<String, &ScanGroupConfig> = b.iter().map(|s| (s.name.to_ascii_lowercase(), s)).collect();

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut diffs = Vec::new();

    for (k, sb) in &map_b {
        if !map_a.contains_key(k) {
            added.push(sb.name.clone());
        }
    }
    for (k, sa) in &map_a {
        match map_b.get(k) {
            None => removed.push(sa.name.clone()),
            Some(sb) => {
                let mut changes = Vec::new();
                push_opt_change(
                    &mut changes,
                    "scan_rate",
                    &sa.scan_rate_ms.map(vijeo_core::format_scan_rate),
                    &sb.scan_rate_ms.map(vijeo_core::format_scan_rate),
                );
                push_opt_change(
                    &mut changes,
                    "data_sharing",
                    &sa.data_sharing.map(|v| v.to_string()),
                    &sb.data_sharing.map(|v| v.to_string()),
                );
                if !changes.is_empty() {
                    diffs.push(ScanGroupDiff { scan_group: sb.name.clone(), changes });
                }
            }
        }
    }

    (added, removed, diffs)
}

fn diff_equipment(
    drv_key: &str,
    a: &[IoEquipmentConfig],
    b: &[IoEquipmentConfig],
    sg_a: &BTreeMap<(String, String), Vec<ScanGroupConfig>>,
    sg_b: &BTreeMap<(String, String), Vec<ScanGroupConfig>>,
) -> (Vec<String>, Vec<String>, Vec<EquipmentDiff>) {
    let map_a: BTreeMap<String, &IoEquipmentConfig> = a.iter().map(|e| (e.name.to_ascii_lowercase(), e)).collect();
    let map_b: BTreeMap<String, &IoEquipmentConfig> = b.iter().map(|e| (e.name.to_ascii_lowercase(), e)).collect();

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut diffs = Vec::new();

    for (k, eb) in &map_b {
        if !map_a.contains_key(k) {
            added.push(eb.name.clone());
        }
    }
    for (k, ea) in &map_a {
        match map_b.get(k) {
            None => removed.push(ea.name.clone()),
            Some(eb) => {
                let mut changes = Vec::new();
                push_opt_change(&mut changes, "protocol_id", &ea.protocol_id, &eb.protocol_id);
                push_opt_change(&mut changes, "address", &ea.address, &eb.address);
                push_opt_change(&mut changes, "ip_address", &ea.ip_address, &eb.ip_address);
                push_opt_change(&mut changes, "port", &ea.port.map(|v| v.to_string()), &eb.port.map(|v| v.to_string()));
                push_opt_change(&mut changes, "unit_id", &ea.unit_id.map(|v| v.to_string()), &eb.unit_id.map(|v| v.to_string()));

                let key = (drv_key.to_owned(), k.clone());
                let (sgs_added, sgs_removed, sgs_diffs) = match (sg_a.get(&key), sg_b.get(&key)) {
                    (Some(la), Some(lb)) => diff_scan_groups(la, lb),
                    (Some(la), None) => (Vec::new(), la.iter().map(|s| s.name.clone()).collect(), Vec::new()),
                    (None, Some(lb)) => (lb.iter().map(|s| s.name.clone()).collect(), Vec::new(), Vec::new()),
                    (None, None) => {
                        let set_a: BTreeSet<&str> = ea.scan_groups.iter().map(String::as_str).collect();
                        let set_b: BTreeSet<&str> = eb.scan_groups.iter().map(String::as_str).collect();
                        let add = set_b.difference(&set_a).map(|s| (*s).to_owned()).collect();
                        let rem = set_a.difference(&set_b).map(|s| (*s).to_owned()).collect();
                        (add, rem, Vec::new())
                    }
                };

                let eq_diff = EquipmentDiff {
                    equipment: eb.name.clone(),
                    changes,
                    scan_groups_added: sgs_added,
                    scan_groups_removed: sgs_removed,
                    scan_group_diffs: sgs_diffs,
                };
                if !eq_diff.is_empty() {
                    diffs.push(eq_diff);
                }
            }
        }
    }

    (added, removed, diffs)
}

fn diff_config(a: &TargetSnapshot, b: &TargetSnapshot) -> ConfigDiff {
    let mut target_changes = Vec::new();
    push_opt_change(&mut target_changes, "family", &a.config.family, &b.config.family);
    push_opt_change(&mut target_changes, "model", &a.config.model, &b.config.model);
    push_opt_change(&mut target_changes, "resolution", &a.config.resolution, &b.config.resolution);
    push_opt_change(&mut target_changes, "description", &a.config.description, &b.config.description);
    push_opt_change(&mut target_changes, "splash_file", &a.config.splash_file, &b.config.splash_file);

    let fields: std::collections::BTreeSet<_> = a.alarm_settings.keys().chain(b.alarm_settings.keys()).collect();
    for field in fields {
        push_opt_change(&mut target_changes, field, &a.alarm_settings.get(field).cloned(), &b.alarm_settings.get(field).cloned());
    }

    // Download (ETH1 / serial)
    push_opt_change(&mut target_changes, "download.ip_address", &a.config.download.ip_address, &b.config.download.ip_address);
    push_opt_change(&mut target_changes, "download.subnet_mask", &a.config.download.subnet_mask, &b.config.download.subnet_mask);
    push_opt_change(&mut target_changes, "download.default_gateway", &a.config.download.default_gateway, &b.config.download.default_gateway);
    push_opt_change(&mut target_changes, "download.path", &a.config.download.path, &b.config.download.path);
    push_opt_change(&mut target_changes, "download.serial_port", &a.config.download.serial_port, &b.config.download.serial_port);
    push_opt_change(
        &mut target_changes,
        "download.baud_rate",
        &a.config.download.baud_rate.map(|v| v.to_string()),
        &b.config.download.baud_rate.map(|v| v.to_string()),
    );

    // ETH2
    match (&a.eth2, &b.eth2) {
        (Some(ea), Some(eb)) => {
            push_str_change(&mut target_changes, "eth2.ip_address", &ea.ip_address, &eb.ip_address);
            push_str_change(&mut target_changes, "eth2.subnet_mask", &ea.subnet_mask, &eb.subnet_mask);
            push_str_change(&mut target_changes, "eth2.default_gateway", &ea.default_gateway, &eb.default_gateway);
        }
        (None, Some(eb)) => {
            target_changes.push(FieldChange { field: "eth2.ip_address".into(), before: None, after: Some(eb.ip_address.clone()) });
            target_changes.push(FieldChange { field: "eth2.subnet_mask".into(), before: None, after: Some(eb.subnet_mask.clone()) });
            target_changes.push(FieldChange { field: "eth2.default_gateway".into(), before: None, after: Some(eb.default_gateway.clone()) });
        }
        (Some(ea), None) => {
            target_changes.push(FieldChange { field: "eth2.ip_address".into(), before: Some(ea.ip_address.clone()), after: None });
            target_changes.push(FieldChange { field: "eth2.subnet_mask".into(), before: Some(ea.subnet_mask.clone()), after: None });
            target_changes.push(FieldChange { field: "eth2.default_gateway".into(), before: Some(ea.default_gateway.clone()), after: None });
        }
        (None, None) => {}
    }

    // Drivers & Equipment
    let drv_a: BTreeMap<String, &IoDriverConfig> = a.config.drivers.iter().map(|d| (d.name.to_ascii_lowercase(), d)).collect();
    let drv_b: BTreeMap<String, &IoDriverConfig> = b.config.drivers.iter().map(|d| (d.name.to_ascii_lowercase(), d)).collect();

    let mut drivers_added = Vec::new();
    let mut drivers_removed = Vec::new();
    let mut driver_diffs = Vec::new();

    for (k, db) in &drv_b {
        if !drv_a.contains_key(k) {
            drivers_added.push(db.name.clone());
        }
    }
    for (k, da) in &drv_a {
        match drv_b.get(k) {
            None => drivers_removed.push(da.name.clone()),
            Some(db) => {
                let mut changes = Vec::new();
                push_opt_change(&mut changes, "manufacturer", &da.manufacturer, &db.manufacturer);
                push_opt_change(&mut changes, "driver_id", &da.driver_id, &db.driver_id);

                let all_keys: BTreeSet<&String> = da.settings.keys().chain(db.settings.keys()).collect();
                for sk in all_keys {
                    let va = da.settings.get(sk).cloned();
                    let vb = db.settings.get(sk).cloned();
                    push_opt_change(&mut changes, &format!("setting.{sk}"), &va, &vb);
                }

                let (eq_added, eq_removed, eq_diffs) = diff_equipment(k, &da.equipment, &db.equipment, &a.scan_groups, &b.scan_groups);
                let dd = DriverDiff {
                    driver: db.name.clone(),
                    changes,
                    equipment_added: eq_added,
                    equipment_removed: eq_removed,
                    equipment_diffs: eq_diffs,
                };
                if !dd.is_empty() {
                    driver_diffs.push(dd);
                }
            }
        }
    }

    ConfigDiff { target_changes, drivers_added, drivers_removed, driver_diffs }
}

fn diff_variables(a: &[VariableInfo], b: &[VariableInfo]) -> (Vec<VariableSummary>, Vec<VariableSummary>, Vec<VariableDiff>) {
    let map_a: BTreeMap<String, &VariableInfo> = a.iter().map(|v| (v.name.to_ascii_lowercase(), v)).collect();
    let map_b: BTreeMap<String, &VariableInfo> = b.iter().map(|v| (v.name.to_ascii_lowercase(), v)).collect();

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut modified = Vec::new();

    for (k, vb) in &map_b {
        if !map_a.contains_key(k) {
            added.push(VariableSummary::from_info(vb));
        }
    }
    for (k, va) in &map_a {
        match map_b.get(k) {
            None => removed.push(VariableSummary::from_info(va)),
            Some(vb) => {
                let mut changes = Vec::new();
                push_str_change(&mut changes, "data_type", &va.data_type, &vb.data_type);
                push_str_change(&mut changes, "source", &va.source, &vb.source);
                push_opt_change(&mut changes, "address", &va.address, &vb.address);
                push_opt_change(&mut changes, "description", &va.description, &vb.description);

                let extra_keys: BTreeSet<&String> = va.extra.keys().chain(vb.extra.keys()).collect();
                for ek in extra_keys {
                    let ea = va.extra.get(ek).cloned();
                    let eb = vb.extra.get(ek).cloned();
                    push_opt_change(&mut changes, ek, &ea, &eb);
                }

                if !changes.is_empty() {
                    modified.push(VariableDiff { name: vb.name.clone(), changes });
                }
            }
        }
    }

    (added, removed, modified)
}

fn flatten_objects<'a>(objs: &'a [PanelObject], out: &mut BTreeMap<String, &'a PanelObject>) {
    for o in objs {
        out.insert(o.path.clone(), o);
        flatten_objects(&o.children, out);
    }
}

fn diff_panel_objects(a: &[PanelObject], b: &[PanelObject]) -> (Vec<ObjectSummary>, Vec<ObjectSummary>, Vec<ObjectDiff>) {
    let mut map_a = BTreeMap::new();
    let mut map_b = BTreeMap::new();
    flatten_objects(a, &mut map_a);
    flatten_objects(b, &mut map_b);

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut modified = Vec::new();

    for (path, ob) in &map_b {
        if !map_a.contains_key(path) {
            added.push(ObjectSummary::from_obj(ob));
        }
    }
    for (path, oa) in &map_a {
        match map_b.get(path) {
            None => removed.push(ObjectSummary::from_obj(oa)),
            Some(ob) => {
                let mut changes = Vec::new();
                push_str_change(&mut changes, "kind", &oa.kind, &ob.kind);
                let moved = oa.left != ob.left || oa.top != ob.top;
                if moved {
                    changes.push(FieldChange {
                        field: "position".into(),
                        before: Some(format!("({}, {})", oa.left, oa.top)),
                        after: Some(format!("({}, {})", ob.left, ob.top)),
                    });
                }
                let resized = oa.width != ob.width || oa.height != ob.height;
                if resized {
                    changes.push(FieldChange {
                        field: "size".into(),
                        before: Some(format!("{}x{}", oa.width, oa.height)),
                        after: Some(format!("{}x{}", ob.width, ob.height)),
                    });
                }
                if oa.strings != ob.strings {
                    changes.push(FieldChange {
                        field: "texts".into(),
                        before: Some(oa.strings.join(" | ")),
                        after: Some(ob.strings.join(" | ")),
                    });
                }
                if oa.variables != ob.variables {
                    changes.push(FieldChange {
                        field: "variables".into(),
                        before: Some(oa.variables.join(", ")),
                        after: Some(ob.variables.join(", ")),
                    });
                }
                push_opt_change(&mut changes, "smart_object", &oa.smart_object, &ob.smart_object);

                let props_a: BTreeMap<&str, &str> = oa.properties.iter().map(|p| (p.name.as_str(), p.value.as_str())).collect();
                let props_b: BTreeMap<&str, &str> = ob.properties.iter().map(|p| (p.name.as_str(), p.value.as_str())).collect();
                let all_p: BTreeSet<&str> = props_a.keys().chain(props_b.keys()).copied().collect();
                for pk in all_p {
                    let va = props_a.get(pk).map(|s| (*s).to_owned());
                    let vb = props_b.get(pk).map(|s| (*s).to_owned());
                    push_opt_change(&mut changes, &format!("property.{pk}"), &va, &vb);
                }

                if !changes.is_empty() {
                    modified.push(ObjectDiff {
                        path: ob.path.clone(),
                        kind: ob.kind.clone(),
                        moved,
                        resized,
                        changes,
                    });
                }
            }
        }
    }

    (added, removed, modified)
}

fn diff_action_lists(a: &[ActionInfo], b: &[ActionInfo]) -> (Vec<ActionSummary>, Vec<ActionSummary>, Vec<ActionDiff>) {
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut modified = Vec::new();

    let max_len = a.len().max(b.len());
    for i in 0..max_len {
        match (a.get(i), b.get(i)) {
            (None, Some(ab)) => added.push(ActionSummary::from_info(ab)),
            (Some(aa), None) => removed.push(ActionSummary::from_info(aa)),
            (Some(aa), Some(ab)) => {
                let mut changes = Vec::new();
                push_str_change(&mut changes, "trigger", &aa.trigger, &ab.trigger);
                push_opt_change(&mut changes, "description", &aa.description, &ab.description);
                push_opt_change(&mut changes, "interlock", &aa.interlock, &ab.interlock);
                push_opt_change(&mut changes, "kind", &aa.kind, &ab.kind);
                push_opt_change(&mut changes, "body", &aa.body, &ab.body);
                if !changes.is_empty() {
                    modified.push(ActionDiff { index: ab.index.or(aa.index), trigger: ab.trigger.clone(), changes });
                }
            }
            (None, None) => {}
        }
    }

    (added, removed, modified)
}

fn diff_scripts(a: &[ExtractedScript], b: &[ExtractedScript]) -> Vec<ScriptDiff> {
    let mut map_a: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut map_b: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for s in a {
        map_a.entry(s.location.clone()).or_default().push(s.source.trim());
    }
    for s in b {
        map_b.entry(s.location.clone()).or_default().push(s.source.trim());
    }

    let all_locs: BTreeSet<&String> = map_a.keys().chain(map_b.keys()).collect();
    let mut out = Vec::new();

    for loc in all_locs {
        let sa = map_a.get(loc).map(|v| v.join("\n---\n"));
        let sb = map_b.get(loc).map(|v| v.join("\n---\n"));
        match (sa, sb) {
            (None, Some(after)) => out.push(ScriptDiff {
                location: loc.clone(),
                status: ScriptChangeKind::Added,
                before: None,
                after: Some(after),
            }),
            (Some(before), None) => out.push(ScriptDiff {
                location: loc.clone(),
                status: ScriptChangeKind::Removed,
                before: Some(before),
                after: None,
            }),
            (Some(before), Some(after)) if before != after => out.push(ScriptDiff {
                location: loc.clone(),
                status: ScriptChangeKind::Modified,
                before: Some(before),
                after: Some(after),
            }),
            _ => {}
        }
    }

    out
}

fn diff_targets(a: &TargetSnapshot, b: &TargetSnapshot, opts: &DiffOptions) -> TargetDiff {
    let config = diff_config(a, b);
    let (variables_added, variables_removed, variables_modified) = diff_variables(&a.variables, &b.variables);

    let map_sa: BTreeMap<(String, String), &ScreenFile> = a.screens.iter().map(|s| ((s.group.to_owned(), s.path()), s)).collect();
    let map_sb: BTreeMap<(String, String), &ScreenFile> = b.screens.iter().map(|s| ((s.group.to_owned(), s.path()), s)).collect();

    let mut screens_added = Vec::new();
    let mut screens_removed = Vec::new();
    let mut screen_diffs = Vec::new();

    for (key, sb) in &map_sb {
        if !map_sa.contains_key(key) {
            screens_added.push(ScreenSummary::from_screen(sb));
        }
    }
    for (key, sa) in &map_sa {
        match map_sb.get(key) {
            None => screens_removed.push(ScreenSummary::from_screen(sa)),
            Some(sb) => {
                let mut metadata_changes = Vec::new();
                if sa.id != sb.id {
                    metadata_changes.push(FieldChange {
                        field: "panel_id".into(),
                        before: Some(sa.id.to_string()),
                        after: Some(sb.id.to_string()),
                    });
                }
                if !opts.include_objects && sa.objects != sb.objects {
                    metadata_changes.push(FieldChange {
                        field: "object_count".into(),
                        before: Some(sa.objects.to_string()),
                        after: Some(sb.objects.to_string()),
                    });
                }

                let (objects_added, objects_removed, objects_modified) = if opts.include_objects {
                    let oa = a.screen_objects.get(key).map(Vec::as_slice).unwrap_or(&[]);
                    let ob = b.screen_objects.get(key).map(Vec::as_slice).unwrap_or(&[]);
                    diff_panel_objects(oa, ob)
                } else {
                    (Vec::new(), Vec::new(), Vec::new())
                };

                let (actions_added, actions_removed, actions_modified) = if opts.include_scripts {
                    let aa = a.screen_actions.get(key).map(Vec::as_slice).unwrap_or(&[]);
                    let ab = b.screen_actions.get(key).map(Vec::as_slice).unwrap_or(&[]);
                    diff_action_lists(aa, ab)
                } else {
                    (Vec::new(), Vec::new(), Vec::new())
                };

                let sd = ScreenDiff {
                    group: sb.group.to_owned(),
                    path: sb.path(),
                    id_a: sa.id,
                    id_b: sb.id,
                    metadata_changes,
                    objects_added,
                    objects_removed,
                    objects_modified,
                    actions_added,
                    actions_removed,
                    actions_modified,
                };
                if !sd.is_empty() {
                    screen_diffs.push(sd);
                }
            }
        }
    }

    let (global_actions_added, global_actions_removed, global_actions_modified) = if opts.include_scripts {
        diff_action_lists(&a.global_actions, &b.global_actions)
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };

    let script_diffs = if opts.include_scripts {
        diff_scripts(&a.scripts, &b.scripts)
    } else {
        Vec::new()
    };

    let identical = config.is_empty()
        && variables_added.is_empty()
        && variables_removed.is_empty()
        && variables_modified.is_empty()
        && screens_added.is_empty()
        && screens_removed.is_empty()
        && screen_diffs.is_empty()
        && global_actions_added.is_empty()
        && global_actions_removed.is_empty()
        && global_actions_modified.is_empty()
        && script_diffs.is_empty();

    TargetDiff {
        target: b.config.name.clone(),
        identical,
        config,
        variables_added,
        variables_removed,
        variables_modified,
        screens_added,
        screens_removed,
        screen_diffs,
        global_actions_added,
        global_actions_removed,
        global_actions_modified,
        script_diffs,
    }
}

/// Semantically diffs two `.vdz` (or `.SwxCF`) project files on disk.
pub fn diff_vdz(a: &Path, b: &Path, opts: &DiffOptions) -> VijeoResult<VdzDiffReport> {
    let mut cfb_a = open_project_cfb(a)?;
    let mut cfb_b = open_project_cfb(b)?;
    diff_cfb(&mut cfb_a, &mut cfb_b, &label_from_path(a), &label_from_path(b), opts)
}

/// Semantically diffs two already-opened `.SwxCF` compound files in memory.
pub fn diff_cfb(
    cfb_a: &mut CompoundFile<Cursor<Vec<u8>>>,
    cfb_b: &mut CompoundFile<Cursor<Vec<u8>>>,
    label_a: &str,
    label_b: &str,
    opts: &DiffOptions,
) -> VijeoResult<VdzDiffReport> {
    let targets_a = swx::read_targets(cfb_a, None);
    let targets_b = swx::read_targets(cfb_b, None);

    let filter = opts.target.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let sel_a: Vec<(usize, &TargetConfig)> = targets_a
        .iter()
        .enumerate()
        .filter(|(_, t)| filter.is_none_or(|f| t.name.eq_ignore_ascii_case(f)))
        .collect();
    let sel_b: Vec<(usize, &TargetConfig)> = targets_b
        .iter()
        .enumerate()
        .filter(|(_, t)| filter.is_none_or(|f| t.name.eq_ignore_ascii_case(f)))
        .collect();

    if let Some(wanted) = filter {
        if sel_a.is_empty() && sel_b.is_empty() {
            return Err(VijeoError::TargetNotFound(wanted.to_owned()));
        }
    }

    let streams_a: Vec<(String, Vec<u8>)> = swx::all_streams(cfb_a).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
    let streams_b: Vec<(String, Vec<u8>)> = swx::all_streams(cfb_b).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();

    let mut db_a = load_tagdb(cfb_a);
    let mut db_b = load_tagdb(cfb_b);

    let map_a: BTreeMap<String, (usize, &TargetConfig)> = sel_a.into_iter().map(|(i, t)| (t.name.to_ascii_lowercase(), (i, t))).collect();
    let map_b: BTreeMap<String, (usize, &TargetConfig)> = sel_b.into_iter().map(|(i, t)| (t.name.to_ascii_lowercase(), (i, t))).collect();

    let mut targets_added = Vec::new();
    let mut targets_removed = Vec::new();
    let mut target_diffs = Vec::new();

    for (k, (_, tb)) in &map_b {
        if !map_a.contains_key(k) {
            targets_added.push(tb.name.clone());
        }
    }
    for (k, (idx_a, ta)) in &map_a {
        match map_b.get(k) {
            None => targets_removed.push(ta.name.clone()),
            Some((idx_b, tb)) => {
                let snap_a = load_target_snapshot(cfb_a, *idx_a, ta, &streams_a, &mut db_a, opts.include_objects, opts.include_scripts);
                let snap_b = load_target_snapshot(cfb_b, *idx_b, tb, &streams_b, &mut db_b, opts.include_objects, opts.include_scripts);
                target_diffs.push(diff_targets(&snap_a, &snap_b, opts));
            }
        }
    }

    let mut summary = DiffSummary {
        targets_added: targets_added.len(),
        targets_removed: targets_removed.len(),
        ..Default::default()
    };

    for td in &target_diffs {
        if !td.identical {
            summary.targets_modified += 1;
        }
        summary.config_changes += td.config.change_count();
        summary.variables_added += td.variables_added.len();
        summary.variables_removed += td.variables_removed.len();
        summary.variables_modified += td.variables_modified.len();
        summary.screens_added += td.screens_added.len();
        summary.screens_removed += td.screens_removed.len();
        summary.screens_modified += td.screen_diffs.len();
        for sd in &td.screen_diffs {
            summary.objects_added += sd.objects_added.len();
            summary.objects_removed += sd.objects_removed.len();
            summary.objects_modified += sd.objects_modified.len();
            summary.actions_added += sd.actions_added.len();
            summary.actions_removed += sd.actions_removed.len();
            summary.actions_modified += sd.actions_modified.len();
        }
        summary.actions_added += td.global_actions_added.len();
        summary.actions_removed += td.global_actions_removed.len();
        summary.actions_modified += td.global_actions_modified.len();
        summary.scripts_changed += td.script_diffs.len();
    }

    let identical = targets_added.is_empty() && targets_removed.is_empty() && target_diffs.iter().all(|t| t.identical);

    Ok(VdzDiffReport {
        path_a: label_a.to_owned(),
        path_b: label_b.to_owned(),
        identical,
        summary,
        targets_added,
        targets_removed,
        target_diffs,
    })
}

// ===============================================================================================================
// 3. Automatic HMI Markdown Documentation Export types & implementation
// ===============================================================================================================

/// Options for automatic HMI Markdown documentation export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocExportOptions {
    /// Optional target name filter (case-insensitive).
    #[serde(default)]
    pub target: Option<String>,
    /// Include system variables (`_CurPanelID`, etc.) in the Variables table (`false` by default).
    #[serde(default)]
    pub include_system_vars: bool,
    /// Include extracted Java scripts (`true` by default).
    #[serde(default = "default_true")]
    pub include_scripts: bool,
    /// Include validation & cross-reference summary (`true` by default).
    #[serde(default = "default_true")]
    pub include_xrefs: bool,
}

impl Default for DocExportOptions {
    fn default() -> Self {
        Self { target: None, include_system_vars: false, include_scripts: true, include_xrefs: true }
    }
}

/// Result of automatic HMI Markdown documentation export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocExportResult {
    pub markdown: String,
    pub targets: Vec<String>,
    pub variable_count: usize,
    pub alarm_count: usize,
    pub screen_count: usize,
    pub action_count: usize,
}

fn md_cell(s: &str) -> String {
    s.replace('|', "\\|").replace("\r\n", "<br>").replace('\n', "<br>").trim().to_owned()
}

fn fmt_num(v: f64) -> String {
    if v == 0.0 {
        "0".into()
    } else if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        v.to_string()
    }
}

fn format_alarm_condition(info: &AlarmInfo) -> String {
    if let Some(trig) = &info.trigger {
        return trig.clone();
    }
    if let Some(num) = &info.numeric {
        let mut parts = Vec::new();
        parts.push(num.alarm_type.as_vijeo_str().to_owned());
        match num.alarm_type {
            NumericAlarmType::Limit => {
                if let Some(v) = num.lolo {
                    parts.push(format!("LoLo={}", fmt_num(v)));
                }
                if let Some(v) = num.lo {
                    parts.push(format!("Lo={}", fmt_num(v)));
                }
                if let Some(v) = num.hi {
                    parts.push(format!("Hi={}", fmt_num(v)));
                }
                if let Some(v) = num.hihi {
                    parts.push(format!("HiHi={}", fmt_num(v)));
                }
            }
            NumericAlarmType::DeviationPercent | NumericAlarmType::DeviationFixed => {
                if let Some(v) = num.target {
                    parts.push(format!("Target={}", fmt_num(v)));
                }
                if let Some(v) = num.minor {
                    parts.push(format!("Minor={}", fmt_num(v)));
                }
                if let Some(v) = num.major {
                    parts.push(format!("Major={}", fmt_num(v)));
                }
            }
        }
        if num.deadband != 0.0 {
            parts.push(format!("Deadband={}", fmt_num(num.deadband)));
        }
        return parts.join(", ");
    }
    "—".into()
}

fn format_var_extras(v: &VariableInfo) -> String {
    const SKIP: &[&str] = &[
        "ScanGroup",
        "Alarms",
        "Alarm",
        "AlarmMessage",
        "AlarmGroup",
        "AlarmSeverity",
        "AlarmTriggerCondition",
        "AlarmType",
        "AlarmDeadband",
        "AlarmLoLo",
        "AlarmLo",
        "AlarmHi",
        "AlarmHiHi",
        "AlarmTarget",
        "AlarmMinor",
        "AlarmMajor",
    ];
    let mut parts = Vec::new();
    for (k, val) in &v.extra {
        if !SKIP.contains(&k.as_str()) {
            parts.push(format!("{k}={val}"));
        }
    }
    if parts.is_empty() {
        "—".into()
    } else {
        parts.join("; ")
    }
}

fn resolve_panel_target(r: &PanelIdRef, base_by_id: &BTreeMap<u32, String>, popup_by_id: &BTreeMap<u32, String>) -> String {
    if r.panel_id == u32::MAX {
        return "Current Popup (-1)".into();
    }
    let map = if r.is_popup { popup_by_id } else { base_by_id };
    match map.get(&r.panel_id) {
        Some(name) => format!("P{} ({name})", r.panel_id),
        None => format!("P{} (unresolved)", r.panel_id),
    }
}

/// Exports client-ready Markdown documentation for a `.vdz` (or `.SwxCF`) project file.
pub fn export_project_docs(vdz: &Path, catalog: Option<&Catalog>, opts: &DocExportOptions) -> VijeoResult<DocExportResult> {
    let mut cfb = open_project_cfb(vdz)?;
    let name = project_name_from_path(vdz);
    export_cfb_docs(&mut cfb, &name, catalog, opts)
}

/// Exports client-ready Markdown documentation from an already-opened `.SwxCF` compound file.
pub fn export_cfb_docs(
    cfb: &mut CompoundFile<Cursor<Vec<u8>>>,
    project_name: &str,
    catalog: Option<&Catalog>,
    opts: &DocExportOptions,
) -> VijeoResult<DocExportResult> {
    let targets = swx::read_targets(cfb, None);
    let filter = opts.target.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let selected: Vec<(usize, &TargetConfig)> = targets
        .iter()
        .enumerate()
        .filter(|(_, t)| filter.is_none_or(|f| t.name.eq_ignore_ascii_case(f)))
        .collect();

    if let Some(wanted) = filter {
        if selected.is_empty() {
            return Err(VijeoError::TargetNotFound(wanted.to_owned()));
        }
    }

    let all_streams: Vec<(String, Vec<u8>)> = swx::all_streams(cfb).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
    let mut tag_db = load_tagdb(cfb);

    let mut total_vars = 0usize;
    let mut total_alarms = 0usize;
    let mut total_screens = 0usize;
    let mut total_actions = 0usize;
    let mut target_names = Vec::new();
    let mut body = String::new();

    for (idx, target) in &selected {
        target_names.push(target.name.clone());
        let prefix = format!("/Targets/{}/", target.storage);
        let target_streams: Vec<(String, Vec<u8>)> = all_streams.iter().filter(|(p, _)| p.starts_with(&prefix)).cloned().collect();
        let stream_map: BTreeMap<String, Vec<u8>> = target_streams.iter().cloned().collect();

        let lang: Option<LangTable> = langdb::load(cfb, *idx).and_then(|(_, r)| r.ok());
        let eth2 = swx::read_eth2(cfb, &target.storage);
        let dual_eth = catalog
            .and_then(|c| target.model.as_deref().and_then(|m| c.dual_ethernet(m)))
            .unwrap_or(false);

        let model_display = match (catalog, target.model.as_deref()) {
            (Some(cat), Some(m)) => {
                let hmi = cat.hmi_type_of(m, target.resolution.as_deref());
                match cat.identify(&hmi) {
                    Some(info) => format!("{} (`{}`)", info.name, info.internal_name),
                    None => format!("`{m}`"),
                }
            }
            (_, Some(m)) => format!("`{m}`"),
            _ => "—".into(),
        };

        let _ = writeln!(body, "## Target: {}\n", target.name);

        // 1. Overview
        let _ = writeln!(body, "### Target Overview\n");
        let _ = writeln!(body, "| Property | Value |");
        let _ = writeln!(body, "| --- | --- |");
        let _ = writeln!(body, "| Model | {} |", md_cell(&model_display));
        if let Some(fam) = &target.family {
            let _ = writeln!(body, "| Family | `{}` |", md_cell(fam));
        }
        if let Some(res) = &target.resolution {
            let _ = writeln!(body, "| Resolution | {} |", md_cell(res));
        }
        if let Some(desc) = &target.description {
            let _ = writeln!(body, "| Description | {} |", md_cell(desc));
        }
        if let Some(splash) = &target.splash_file {
            let _ = writeln!(body, "| Splash Screen | `{}` |", md_cell(splash));
        }
        if let Some(ref lt) = lang {
            let langs = lt.language_names().join(", ");
            if !langs.is_empty() {
                let _ = writeln!(body, "| Languages | {} |", md_cell(&langs));
            }
        }
        if let Some(ip) = &target.download.ip_address {
            let _ = writeln!(body, "| Download IP (ETH1) | `{}` |", md_cell(ip));
        }
        if let Some(mask) = &target.download.subnet_mask {
            let _ = writeln!(body, "| Subnet Mask (ETH1) | `{}` |", md_cell(mask));
        }
        if let Some(gw) = &target.download.default_gateway {
            let _ = writeln!(body, "| Default Gateway (ETH1) | `{}` |", md_cell(gw));
        }
        if let Some(p) = &target.download.path {
            let _ = writeln!(body, "| Download Path | `{}` |", md_cell(p));
        }
        if let Some(sp) = &target.download.serial_port {
            let baud = target.download.baud_rate.map(|b| format!(" ({b} bps)")).unwrap_or_default();
            let _ = writeln!(body, "| Serial Port | `{}`{} |", md_cell(sp), baud);
        }
        if let Some(ref e2) = eth2 {
            let label = if dual_eth { "ETH2" } else { "Secondary Network" };
            let _ = writeln!(
                body,
                "| {label} | IP `{}` / Mask `{}` / GW `{}` |",
                md_cell(&e2.ip_address),
                md_cell(&e2.subnet_mask),
                md_cell(&e2.default_gateway)
            );
        }
        let _ = writeln!(body);

        // 2. PLC Communications & Scan Groups
        let _ = writeln!(body, "### PLC Communications & Scan Groups\n");
        if target.drivers.is_empty() {
            let _ = writeln!(body, "_No I/O drivers configured._\n");
        } else {
            let _ = writeln!(body, "| Driver | Manufacturer | Equipment | Protocol | Address / IP | Port | Unit ID | Scan Groups |");
            let _ = writeln!(body, "| --- | --- | --- | --- | --- | --- | --- | --- |");
            for drv in &target.drivers {
                let mfg = drv.manufacturer.as_deref().unwrap_or("—");
                if drv.equipment.is_empty() {
                    let _ = writeln!(body, "| {} | {} | — | — | — | — | — | — |", md_cell(&drv.name), md_cell(mfg));
                    continue;
                }
                for eq in &drv.equipment {
                    let proto = eq.protocol_id.as_deref().unwrap_or("—");
                    let addr = eq
                        .ip_address
                        .as_deref()
                        .or(eq.address.as_deref())
                        .unwrap_or("—");
                    let port = eq.port.map(|p| p.to_string()).unwrap_or_else(|| "—".into());
                    let unit = eq.unit_id.map(|u| u.to_string()).unwrap_or_else(|| "—".into());
                    let sgs = match swx::read_scan_groups(cfb, &target.storage, &drv.storage, &eq.storage) {
                        Ok(list) if !list.is_empty() => list
                            .iter()
                            .map(|sg| match sg.scan_rate_ms {
                                Some(ms) => format!("{} ({})", sg.name, vijeo_core::format_scan_rate(ms)),
                                None => sg.name.clone(),
                            })
                            .collect::<Vec<_>>()
                            .join(", "),
                        _ if !eq.scan_groups.is_empty() => eq.scan_groups.join(", "),
                        _ => "—".into(),
                    };
                    let _ = writeln!(
                        body,
                        "| {} | {} | {} | {} | `{}` | {} | {} | {} |",
                        md_cell(&drv.name),
                        md_cell(mfg),
                        md_cell(&eq.name),
                        md_cell(proto),
                        md_cell(addr),
                        md_cell(&port),
                        md_cell(&unit),
                        md_cell(&sgs)
                    );
                }
            }
            let _ = writeln!(body);
        }

        // 3. Variables & 4. Alarms
        let mut target_vars = Vec::new();
        let mut target_alarms: Vec<(String, String, AlarmInfo)> = Vec::new();
        let mut target_usage: Option<usage::Usage> = None;

        if let Some(ref mut db) = tag_db {
            if *idx < db.targets && db.select(*idx).is_ok() {
                if let Some(ref lt) = lang {
                    db.messages = lt.texts();
                }
                target_vars = db.variables(&target.name, true, opts.include_system_vars);
                let mut vars_sorted: Vec<_> = db.vars.iter().filter(|v| opts.include_system_vars || !v.system).collect();
                vars_sorted.sort_by(|a, b| a.name.cmp(&b.name));
                for v in vars_sorted {
                    if let Some(ai) = db.alarm_info(v) {
                        let ty = db.data_type_name(v.props.iter().find(|p| p.id == crate::tagdb::prop::TYPE).and_then(|p| p.int()));
                        target_alarms.push((v.name.clone(), ty, ai));
                    }
                }
                if opts.include_xrefs {
                    target_usage = Some(usage::scan(db, &target_streams));
                }
            }
        }

        total_vars += target_vars.len();
        total_alarms += target_alarms.len();

        let _ = writeln!(body, "### Variables ({})\n", target_vars.len());
        if target_vars.is_empty() {
            let _ = writeln!(body, "_No variables defined._\n");
        } else {
            let _ = writeln!(body, "| Name | Type | Source | Scan Group | Address | Properties | Description |");
            let _ = writeln!(body, "| --- | --- | --- | --- | --- | --- | --- |");
            for v in &target_vars {
                let sg = v.extra.get("ScanGroup").map(String::as_str).unwrap_or("—");
                let addr = v.address.as_deref().unwrap_or("—");
                let desc = v.description.as_deref().unwrap_or("—");
                let extras = format_var_extras(v);
                let _ = writeln!(
                    body,
                    "| `{}` | {} | {} | {} | {} | {} | {} |",
                    md_cell(&v.name),
                    md_cell(&v.data_type),
                    md_cell(&v.source),
                    md_cell(sg),
                    md_cell(addr),
                    md_cell(&extras),
                    md_cell(desc)
                );
            }
            let _ = writeln!(body);
        }

        let _ = writeln!(body, "### Alarms ({})\n", target_alarms.len());
        if target_alarms.is_empty() {
            let _ = writeln!(body, "_No alarms configured._\n");
        } else {
            let _ = writeln!(body, "| Variable | Type | Enabled | Group | Severity | Trigger / Limits | Message |");
            let _ = writeln!(body, "| --- | --- | --- | --- | --- | --- | --- |");
            for (vname, vty, ai) in &target_alarms {
                let en = if ai.enabled { "Yes" } else { "No" };
                let cond = format_alarm_condition(ai);
                let msg = ai.message.as_deref().unwrap_or("—");
                let _ = writeln!(
                    body,
                    "| `{}` | {} | {} | {} | {} | {} | {} |",
                    md_cell(vname),
                    md_cell(vty),
                    en,
                    md_cell(&ai.group),
                    ai.severity,
                    md_cell(&cond),
                    md_cell(msg)
                );
            }
            let _ = writeln!(body);
        }

        // 5. Screens & Navigation Map
        let screen_list = screens::screens(&stream_map);
        total_screens += screen_list.len();

        let mut base_by_id = BTreeMap::new();
        let mut popup_by_id = BTreeMap::new();
        for s in &screen_list {
            if s.group == screens::POPUP {
                popup_by_id.insert(s.id, s.path());
            } else {
                base_by_id.insert(s.id, s.path());
            }
        }

        let _ = writeln!(body, "### Screens & Navigation Map ({})\n", screen_list.len());
        if screen_list.is_empty() {
            let _ = writeln!(body, "_No screens defined._\n");
        } else {
            let _ = writeln!(body, "| Group | PanelID | Path | Window | Objects |");
            let _ = writeln!(body, "| --- | --- | --- | --- | --- |");
            for s in &screen_list {
                let win = s.window.as_ref().map(|(w, wid)| format!("{wid}: {w}")).unwrap_or_else(|| "—".into());
                let _ = writeln!(
                    body,
                    "| {} | {} | `{}` | {} | {} |",
                    md_cell(s.group),
                    s.id,
                    md_cell(&s.path()),
                    md_cell(&win),
                    s.objects
                );
            }
            let _ = writeln!(body);
        }

        let nav_refs = actions::collect_panel_refs(&stream_map);
        if !nav_refs.is_empty() {
            let _ = writeln!(body, "#### Navigation Transitions ({})\n", nav_refs.len());
            let _ = writeln!(body, "| Source | Action | Target Panel |");
            let _ = writeln!(body, "| --- | --- | --- |");
            for r in &nav_refs {
                let dest = resolve_panel_target(r, &base_by_id, &popup_by_id);
                let _ = writeln!(body, "| {} | {} | {} |", md_cell(&r.location), md_cell(r.kind), md_cell(&dest));
            }
            let _ = writeln!(body);
        }

        // 6. Global & Panel Actions / Scripts
        let globals = actions::global_actions(&stream_map, &target.name).unwrap_or_default();
        let mut panel_acts: Vec<(String, ActionInfo)> = Vec::new();
        for s in &screen_list {
            for a in actions::panel_actions_raw(&stream_map, &s.dir).unwrap_or_default() {
                panel_acts.push((s.label(), actions::to_action_info(&target.name, &a)));
            }
        }
        let target_action_count = globals.len() + panel_acts.len();
        total_actions += target_action_count;

        let _ = writeln!(body, "### Actions & Scripts ({})\n", target_action_count);
        if globals.is_empty() && panel_acts.is_empty() {
            let _ = writeln!(body, "_No global or panel actions configured._\n");
        } else {
            if !globals.is_empty() {
                let _ = writeln!(body, "#### Global Actions ({})\n", globals.len());
                let _ = writeln!(body, "| # | Trigger | Interlock | Kind | Description | Operations |");
                let _ = writeln!(body, "| --- | --- | --- | --- | --- | --- |");
                for a in &globals {
                    let idx_s = a.index.map(|i| i.to_string()).unwrap_or_else(|| "—".into());
                    let il = a.interlock.as_deref().unwrap_or("—");
                    let kd = a.kind.as_deref().unwrap_or("—");
                    let desc = a.description.as_deref().unwrap_or("—");
                    let op_preview = a
                        .body
                        .as_deref()
                        .map(|b| {
                            let first = b.lines().next().unwrap_or("");
                            if b.lines().count() > 1 {
                                format!("{first} …")
                            } else {
                                first.to_owned()
                            }
                        })
                        .unwrap_or_else(|| "—".into());
                    let _ = writeln!(
                        body,
                        "| {} | {} | {} | {} | {} | `{}` |",
                        idx_s,
                        md_cell(&a.trigger),
                        md_cell(il),
                        md_cell(kd),
                        md_cell(desc),
                        md_cell(&op_preview)
                    );
                }
                let _ = writeln!(body);
            }

            if !panel_acts.is_empty() {
                let _ = writeln!(body, "#### Panel Actions ({})\n", panel_acts.len());
                let _ = writeln!(body, "| Panel | # | Trigger | Interlock | Kind | Description |");
                let _ = writeln!(body, "| --- | --- | --- | --- | --- | --- |");
                for (plabel, a) in &panel_acts {
                    let idx_s = a.index.map(|i| i.to_string()).unwrap_or_else(|| "—".into());
                    let il = a.interlock.as_deref().unwrap_or("—");
                    let kd = a.kind.as_deref().unwrap_or("—");
                    let desc = a.description.as_deref().unwrap_or("—");
                    let _ = writeln!(
                        body,
                        "| {} | {} | {} | {} | {} | {} |",
                        md_cell(plabel),
                        idx_s,
                        md_cell(&a.trigger),
                        md_cell(il),
                        md_cell(kd),
                        md_cell(desc)
                    );
                }
                let _ = writeln!(body);
            }
        }

        if opts.include_scripts {
            let scripts = actions::extract_scripts(&stream_map);
            if !scripts.is_empty() {
                let _ = writeln!(body, "#### Scripts ({})\n", scripts.len());
                for sc in &scripts {
                    let _ = writeln!(body, "**{}**\n", sc.location);
                    let _ = writeln!(body, "```java");
                    let _ = writeln!(body, "{}", sc.source.trim_end());
                    let _ = writeln!(body, "```\n");
                }
            }
        }

        // 7. Validation & Cross-Reference Summary
        if opts.include_xrefs {
            let _ = writeln!(body, "### Validation & Cross-Reference Summary\n");
            let val_opts = ValidateOptions {
                target: Some(target.name.clone()),
                include_unused: true,
                include_scripts: opts.include_scripts,
            };
            match vdz_validate::validate_cfb(cfb, catalog, &val_opts) {
                Ok(rep) => {
                    let status = if rep.valid { "PASS (0 errors)" } else { "ISSUES FOUND" };
                    let _ = writeln!(
                        body,
                        "- **Validation Status**: {status} — {} error(s), {} warning(s), {} info",
                        rep.errors, rep.warnings, rep.info
                    );
                    if let Some(ref u) = target_usage {
                        let unused: Vec<&str> = target_vars
                            .iter()
                            .filter(|v| !v.name.starts_with('_') && !u.references.contains_key(&v.name))
                            .map(|v| v.name.as_str())
                            .collect();
                        let _ = writeln!(body, "- **Broken Variable Links**: {}", u.broken.len());
                        let _ = writeln!(body, "- **Unused Variables**: {}", unused.len());
                        let _ = writeln!(body);

                        if !u.broken.is_empty() {
                            let _ = writeln!(body, "#### Broken Variable Links\n");
                            let _ = writeln!(body, "| Location | Missing Variable | Tag ID |");
                            let _ = writeln!(body, "| --- | --- | --- |");
                            for b in &u.broken {
                                let _ = writeln!(body, "| {} | `{}` | {} |", md_cell(&b.location), md_cell(&b.name), b.id);
                            }
                            let _ = writeln!(body);
                        }

                        if !unused.is_empty() {
                            let shown: Vec<String> = unused.iter().take(50).map(|n| format!("`{n}`")).collect();
                            let more = unused.len().saturating_sub(50);
                            if more > 0 {
                                let _ = writeln!(body, "**Unused Variables**: {}, _…and {more} more_\n", shown.join(", "));
                            } else {
                                let _ = writeln!(body, "**Unused Variables**: {}\n", shown.join(", "));
                            }
                        }
                    } else {
                        let _ = writeln!(body);
                    }

                    let notable: Vec<_> = rep
                        .diagnostics
                        .iter()
                        .filter(|d| matches!(d.severity, DiagnosticSeverity::Error | DiagnosticSeverity::Warning))
                        .collect();
                    if !notable.is_empty() {
                        let _ = writeln!(body, "#### Validation Errors & Warnings\n");
                        let _ = writeln!(body, "| Severity | Code | Rule | Location | Message |");
                        let _ = writeln!(body, "| --- | --- | --- | --- | --- |");
                        for d in notable {
                            let sev = match d.severity {
                                DiagnosticSeverity::Error => "Error",
                                DiagnosticSeverity::Warning => "Warning",
                                DiagnosticSeverity::Info => "Info",
                            };
                            let code = d.code.map(|c| c.to_string()).unwrap_or_else(|| "—".into());
                            let _ = writeln!(
                                body,
                                "| {} | {} | `{}` | {} | {} |",
                                sev,
                                code,
                                md_cell(&d.rule),
                                md_cell(&d.location),
                                md_cell(&d.message)
                            );
                        }
                        let _ = writeln!(body);
                    }
                }
                Err(e) => {
                    let _ = writeln!(body, "_Validation skipped: {e}_\n");
                }
            }
        }
    }

    let mut markdown = String::new();
    let _ = writeln!(markdown, "# {project_name} — HMI Project Documentation\n");
    let _ = writeln!(markdown, "| Metric | Count |");
    let _ = writeln!(markdown, "| --- | --- |");
    let _ = writeln!(markdown, "| Targets | {} |", target_names.len());
    let _ = writeln!(markdown, "| Variables | {total_vars} |");
    let _ = writeln!(markdown, "| Alarms | {total_alarms} |");
    let _ = writeln!(markdown, "| Screens | {total_screens} |");
    let _ = writeln!(markdown, "| Actions | {total_actions} |\n");
    markdown.push_str(&body);

    Ok(DocExportResult {
        markdown,
        targets: target_names,
        variable_count: total_vars,
        alarm_count: total_alarms,
        screen_count: total_screens,
        action_count: total_actions,
    })
}

// ===============================================================================================================
// 4. Unit tests
// ===============================================================================================================

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::tagdb::{Settings, TagDb};
    use vijeo_core::{DownloadChanges, TargetConfigChanges};

    const MODBUS_VDZ: &str = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz";

    fn analog_alarm_swx() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/analogicalarm/analogicalarm.SwxCF")
    }

    #[test]
    fn diff_identical_vdz_is_identical() {
        let p = Path::new(MODBUS_VDZ);
        if !p.is_file() {
            return;
        }
        let report = diff_vdz(p, p, &DiffOptions::default()).unwrap();
        assert!(report.identical, "expected identical diff, got: {report:#?}");
        assert!(report.targets_added.is_empty());
        assert!(report.targets_removed.is_empty());
        assert_eq!(report.summary.targets_modified, 0);
        assert_eq!(report.summary.config_changes, 0);
        assert_eq!(report.summary.variables_added, 0);
        assert_eq!(report.summary.variables_removed, 0);
        assert_eq!(report.summary.variables_modified, 0);
        assert_eq!(report.summary.screens_added, 0);
        assert_eq!(report.summary.screens_removed, 0);
        assert_eq!(report.summary.screens_modified, 0);
        assert_eq!(report.summary.scripts_changed, 0);
    }

    #[test]
    fn diff_detects_config_variable_and_screen_changes() {
        let p = Path::new(MODBUS_VDZ);
        if !p.is_file() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("vijeo-mcp-diff-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let modified_vdz = dir.join("modified.vdz");

        let mut cfb = swx::open_vdz(p).unwrap();
        let targets = swx::read_targets(&mut cfb, None);
        let t0 = targets[0].clone();

        // 1. Modify download IP address
        let cfg_changes = TargetConfigChanges {
            download: Some(DownloadChanges {
                ip_address: Some("10.10.20.99".into()),
                subnet_mask: Some("255.255.255.0".into()),
                default_gateway: Some("0.0.0.0".into()),
            }),
            equipment: Vec::new(),
        };
        swx::edit_target(&mut cfb, &t0, &cfg_changes, false).unwrap();

        // 2. Add, modify, and delete variables in TagDatabase
        let mut db = TagDb::parse(
            swx::stream(&mut cfb, "/Services/TagDatabase").unwrap(),
            swx::stream(&mut cfb, "/Services/NameServer").unwrap(),
        )
        .unwrap();
        db.add_variable(
            "DiffTestVar",
            "INT",
            &Settings { initial_value: Some("42".into()), description: Some("Added in diff test".into()), ..Default::default() },
        )
        .unwrap();
        db.set_variable(
            "MyController.Energy.iTimeSec",
            &Settings { address: Some("%MW777".into()), description: Some("Updated seconds".into()), ..Default::default() },
        )
        .unwrap();
        db.delete_variable("xRTCSyncDone").unwrap();
        let (new_tagdb, new_ns) = db.into_streams();
        swx::write_stream(&mut cfb, "/Services/TagDatabase", &new_tagdb).unwrap();
        swx::write_stream(&mut cfb, "/Services/NameServer", &new_ns).unwrap();

        // 3. Create a new screen offline
        screens::create_panel(&mut cfb, 0, "DiffAddedPanel", None).unwrap();

        let swx_bytes = swx::into_bytes(cfb).unwrap();
        crate::vdz::replace_swx(p, &modified_vdz, &swx_bytes).unwrap();

        let report = diff_vdz(p, &modified_vdz, &DiffOptions::default()).unwrap();
        assert!(!report.identical);
        assert_eq!(report.summary.targets_modified, 1);
        assert!(report.summary.config_changes >= 1);
        assert_eq!(report.summary.variables_added, 1);
        assert_eq!(report.summary.variables_removed, 1);
        assert_eq!(report.summary.variables_modified, 1);
        assert_eq!(report.summary.screens_added, 1);

        let td = &report.target_diffs[0];
        assert!(td
            .config
            .target_changes
            .iter()
            .any(|c| c.field == "download.ip_address" && c.after.as_deref() == Some("10.10.20.99")));
        assert!(td.variables_added.iter().any(|v| v.name == "DiffTestVar" && v.data_type == "INT"));
        assert!(td.variables_removed.iter().any(|v| v.name == "xRTCSyncDone"));
        let mod_var = td.variables_modified.iter().find(|v| v.name == "MyController.Energy.iTimeSec").unwrap();
        assert!(mod_var.changes.iter().any(|c| c.field == "address" && c.after.as_deref() == Some("%MW777")));
        assert!(mod_var.changes.iter().any(|c| c.field == "description" && c.after.as_deref() == Some("Updated seconds")));
        assert!(td.screens_added.iter().any(|s| s.path == "DiffAddedPanel"));

        // Target filter miss returns TargetNotFound
        let err = diff_vdz(
            p,
            &modified_vdz,
            &DiffOptions { target: Some("NoSuchTarget".into()), ..Default::default() },
        );
        assert!(matches!(err, Err(VijeoError::TargetNotFound(_))));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn diff_detects_rectangle_fill_without_geometry_or_text_changes() {
        use crate::widgets::{anim, shapes::{Color, Rectangle}};
        let make = |color| {
            let mut r = Rectangle::default_rectangle(30, 20);
            r.fore_trans = 0;
            r.fore_color = color;
            let node = crate::objects::Node::new_leaf(
                anim::guid("{3BE64A91-D329-4653-9891-AA4EE97464C2}"), "Cell", [0, 0, 30, 20],
                &anim::write_ext(&[]).unwrap(), &r.write(),
            ).unwrap();
            snapshot_object(&node, None)
        };
        let (_, _, modified) = diff_panel_objects(&[make(Color::BLACK)], &[make(Color::rgb(170, 37, 55))]);
        assert_eq!(modified.len(), 1);
        assert_eq!(modified[0].changes[0].field, "property.fill_color");
        assert_eq!(modified[0].changes[0].after.as_deref(), Some("AA2537"));
    }
    #[test]
    fn diff_detects_object_and_script_changes() {
        // 1. Direct PanelObject diff: moved, resized, text, variable, added, removed
        let obj_a = vec![
            PanelObject {
                path: "BtnStart".into(),
                name: "BtnStart".into(),
                kind: "Switch".into(),
                left: 10,
                top: 20,
                width: 80,
                height: 30,
                strings: vec!["START".into()],
                variables: vec!["Motor.xStart".into()],
                smart_object: None,
                properties: Vec::new(),
                children: Vec::new(),
            },
            PanelObject {
                path: "OldLabel".into(),
                name: "OldLabel".into(),
                kind: "Text".into(),
                left: 0,
                top: 0,
                width: 50,
                height: 15,
                strings: vec!["Legacy".into()],
                variables: Vec::new(),
                smart_object: None,
                properties: Vec::new(),
                children: Vec::new(),
            },
        ];
        let obj_b = vec![
            PanelObject {
                path: "BtnStart".into(),
                name: "BtnStart".into(),
                kind: "Switch".into(),
                left: 30,
                top: 20,
                width: 100,
                height: 30,
                strings: vec!["RUN".into()],
                variables: vec!["Motor.xRun".into()],
                smart_object: None,
                properties: Vec::new(),
                children: Vec::new(),
            },
            PanelObject {
                path: "NewLamp".into(),
                name: "NewLamp".into(),
                kind: "Lamp".into(),
                left: 150,
                top: 20,
                width: 24,
                height: 24,
                strings: Vec::new(),
                variables: vec!["Motor.xRunning".into()],
                smart_object: None,
                properties: Vec::new(),
                children: Vec::new(),
            },
        ];

        let (added, removed, modified) = diff_panel_objects(&obj_a, &obj_b);
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].path, "NewLamp");
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].path, "OldLabel");
        assert_eq!(modified.len(), 1);
        assert!(modified[0].moved);
        assert!(modified[0].resized);
        assert!(modified[0].changes.iter().any(|c| c.field == "texts"));
        assert!(modified[0].changes.iter().any(|c| c.field == "variables"));

        // 2. Global action & script diff on real CFB in memory
        let p = Path::new(MODBUS_VDZ);
        if !p.is_file() {
            return;
        }
        let mut cfb_a = swx::open_vdz(p).unwrap();
        let mut cfb_b = swx::open_vdz(p).unwrap();
        let st = swx::target_storages(&cfb_b)[0].clone();

        // Inject a global startup script into cfb_b
        let mut w = crate::widgets::bin::Writer::new();
        w.u8(2); // version
        w.u32(0); // reserved
        w.u8(1); // trigger_count
        w.u16(4); // Event
        w.u16(1); // trigger_id
        w.u16(1); // publish_to
        w.u16(0); // has_interlock
        w.u16(1); // OnStartup
        w.u8(1); // action_count
        w.bstr("Startup init");
        w.u8(1); // op_count
        crate::widgets::action::Action::new(
            crate::widgets::action::Op::Script {
                source: "int x = 1;".into(),
                compiled: String::new(),
            },
            1,
        )
        .write(&mut w);
        w.u32(0x1CED_50DA);
        let stream_path = format!("/Targets/{st}/Component 1/ActionsManagerStorage/ActionsManagerStream");
        if cfb_b.is_stream(&stream_path) {
            swx::write_stream(&mut cfb_b, &stream_path, &w.o).unwrap();
            let rep = diff_cfb(&mut cfb_a, &mut cfb_b, "A", "B", &DiffOptions::default()).unwrap();
            assert!(!rep.identical);
            assert!(
                rep.summary.actions_added + rep.summary.actions_removed + rep.summary.actions_modified > 0
                    || rep.summary.scripts_changed > 0
            );
            assert!(rep.target_diffs[0].script_diffs.iter().any(|s| s.after.as_deref() == Some("int x = 1;")));

            // With include_scripts = false, script/action changes are ignored
            let rep_no_scripts = diff_cfb(
                &mut cfb_a,
                &mut cfb_b,
                "A",
                "B",
                &DiffOptions { target: None, include_objects: false, include_scripts: false },
            )
            .unwrap();
            assert!(rep_no_scripts.identical);
        }
    }

    #[test]
    fn export_docs_modbus_example() {
        let p = Path::new(MODBUS_VDZ);
        if !p.is_file() {
            return;
        }
        let res = export_project_docs(p, None, &DocExportOptions::default()).unwrap();
        assert_eq!(res.targets.len(), 1);
        assert!(res.variable_count >= 180, "expected >=180 vars, got {}", res.variable_count);
        assert!(res.screen_count >= 5, "expected >=5 screens, got {}", res.screen_count);
        assert!(res.markdown.contains("# Compact_Modbus SL_M221"));
        assert!(res.markdown.contains("### Target Overview"));
        assert!(res.markdown.contains("### PLC Communications & Scan Groups"));
        assert!(res.markdown.contains("### Variables ("));
        assert!(res.markdown.contains("### Alarms ("));
        assert!(res.markdown.contains("### Screens & Navigation Map ("));
        assert!(res.markdown.contains("### Actions & Scripts ("));
        assert!(res.markdown.contains("### Validation & Cross-Reference Summary"));
        assert!(res.markdown.contains("MyController.Energy.reTotalEnergy"));
    }

    #[test]
    fn export_docs_analog_alarm_swx() {
        let p = analog_alarm_swx();
        if !p.is_file() {
            return;
        }
        let res = export_project_docs(&p, None, &DocExportOptions::default()).unwrap();
        assert_eq!(res.targets.len(), 1);
        assert!(res.alarm_count >= 1, "expected numeric alarms in analogicalarm.SwxCF");
        assert!(res.markdown.contains("# analogicalarm — HMI Project Documentation"));
        assert!(res.markdown.contains("REAL01"));
        assert!(res.markdown.contains("LoLo="));
        assert!(res.markdown.contains("HiHi="));
    }
}
