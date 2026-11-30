//! Target screens read and manipulated directly in the `.vdz`, without Vijeo: base panels (with their folders),
//! master panels, and popup windows, including the number shown in the Navigator, object reading with text
//! resolution via `LangManagerData`, and offline lifecycle operations (create, clone, rename, delete, and folders).
//!
//! Each group is a storage containing `FolderList` (`FolderN` storages for its folders), `WindowList` (`PanelN`
//! storages for its panels), and `WindowEditorProperties` (`NameServer` group, `PanelN` storage counter, and for
//! folders, name and id). Each panel has `WindowObject` (`u32 0x0B | u32 name_id | BSTR name | u32 PanelID…`) and
//! `GraphicalObject` (its objects). Popup windows live under `PopupWindowList/UniqueNameK` (listed in
//! `PopupWindows`), with `PageListProperties` (`u32 6 | u32 name_id | u32 WindowID…` and the name) and their panels.

use std::collections::BTreeMap;

use vijeo_core::{PanelObject, SmartProperty};

use crate::langdb::LangTable;
use crate::objects::{strings_in, Node, PanelObjects};
use crate::widgets::{action, display, hmi, lamp, shapes, smartobj, switch};

pub const BASE: &str = "Base Panels";
pub const MASTER: &str = "Master Panels";
pub const POPUP: &str = "Popup Windows";

type Cfb = cfb::CompoundFile<std::io::Cursor<Vec<u8>>>;

/// Panel in the `.vdz`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenFile {
    /// [`BASE`], [`MASTER`], or [`POPUP`].
    pub group: &'static str,
    /// Enclosing folders (excluding the popup window itself).
    pub folders: Vec<String>,
    pub name: String,
    /// PanelID (`21` in `21: RFID_1`; 10001… for popup window panels, 1000001… for master panels).
    pub id: u32,
    /// Enclosing popup window and its WindowID (`1` in `1: ComErrorCodes`).
    pub window: Option<(String, u32)>,
    /// Panel storage path (`…/BasePanelsList/Folder0/Panel3`, using `/`).
    pub dir: String,
    /// Top-level object count (groups count as one).
    pub objects: usize,
}

impl ScreenFile {
    /// Path within the group, matching Vijeo XML: `Folder\Panel`; for popups, `Folder\Window\Panel`.
    pub fn path(&self) -> String {
        let mut parts = self.folders.clone();
        if let Some((w, _)) = &self.window {
            parts.push(w.clone());
        }
        parts.push(self.name.clone());
        parts.join("\\")
    }

    /// Human-readable location, matching XML references: `Folder «F» › Panel «P»`, `Window «W» › Panel «P»`,
    /// `MasterPanel «M»`.
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = self.folders.iter().map(|f| format!("Folder «{f}»")).collect();
        match (self.group, &self.window) {
            (_, Some((w, _))) => {
                parts.push(format!("Window «{w}»"));
                parts.push(format!("Panel «{}»", self.name));
            }
            (MASTER, None) => parts.push(format!("MasterPanel «{}»", self.name)),
            _ => parts.push(format!("Panel «{}»", self.name)),
        }
        parts.join(" › ")
    }
}

/// Result of [`read_panel_objects`].
#[derive(Debug, Clone)]
pub struct ReadPanelResult {
    pub screen: ScreenFile,
    /// Total object count including objects nested inside groups.
    pub count: usize,
    pub objects: Vec<PanelObject>,
}

/// Result of [`rename_panel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamedScreen {
    pub group: String,
    pub old_path: String,
    pub path: String,
    pub name: String,
    pub id: u32,
}

/// Result of [`delete_panel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedScreen {
    pub group: String,
    pub path: String,
    pub name: String,
    pub id: u32,
    pub dangling_references: Vec<String>,
}

/// Result of [`create_panel`] / [`clone_panel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedScreen {
    pub group: String,
    pub path: String,
    pub name: String,
    pub id: u32,
    pub storage_dir: String,
}

/// Result of [`create_folder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedFolder {
    pub path: String,
    pub name: String,
    pub storage_dir: String,
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

fn put_u32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

fn bstr_at(b: &[u8], o: usize) -> Option<(String, usize)> {
    let n = u32_at(b, o)? as usize;
    if n < 2 || !n.is_multiple_of(2) {
        return None;
    }
    let body = b.get(o + 4..o + 4 + n)?;
    if body[n - 2..] != [0, 0] {
        return None;
    }
    let units: Vec<u16> = body[..n - 2].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    Some((String::from_utf16(&units).ok()?, o + 4 + n))
}

fn bstr_bytes(s: &str) -> Vec<u8> {
    let mut text: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
    text.extend([0, 0]);
    let mut out = (text.len() as u32).to_le_bytes().to_vec();
    out.extend(text);
    out
}

fn first_string_ref(streams: &BTreeMap<String, &[u8]>, path: &str) -> Option<String> {
    streams.get(path).and_then(|b| strings_in(b, 0).into_iter().next())
}

/// `(name_id, name, panel_id, after_id)` from `WindowObject`.
fn parse_window_object(b: &[u8]) -> Option<(u32, String, u32, usize)> {
    if u32_at(b, 0) != Some(0x0B) {
        return None;
    }
    let name_id = u32_at(b, 4)?;
    let (name, end) = bstr_at(b, 8)?;
    let panel_id = u32_at(b, end)?;
    Some((name_id, name, panel_id, end + 4))
}

/// Name and PanelID of a panel (`WindowObject`).
fn window_object(b: &[u8]) -> Option<(String, u32)> {
    let (_, name, id, _) = parse_window_object(b)?;
    Some((name, id))
}

fn rewrite_window_object(b: &[u8], name_id: u32, name: &str, panel_id: u32) -> Result<Vec<u8>, String> {
    let (_, _, _, after_id) = parse_window_object(b).ok_or("unrecognized WindowObject")?;
    let mut out = Vec::with_capacity(b.len() + 32);
    out.extend_from_slice(&0x0Bu32.to_le_bytes());
    out.extend_from_slice(&name_id.to_le_bytes());
    out.extend_from_slice(&bstr_bytes(name));
    out.extend_from_slice(&panel_id.to_le_bytes());
    out.extend_from_slice(&b[after_id..]);
    Ok(out)
}

/// `(name_id, window_id, name, len_field_offset, str_end)` from `PageListProperties` (popup window).
fn parse_page_list_props(b: &[u8]) -> Option<(u32, u32, String, usize, usize)> {
    if u32_at(b, 0) != Some(6) {
        return None;
    }
    let name_id = u32_at(b, 4)?;
    let window_id = u32_at(b, 8)?;
    // The name is stored in a BSTR near the end (preceded by u32 len1 == len2 in 6.3).
    for o in 48..b.len().saturating_sub(6) {
        if let Some((name, end)) = bstr_at(b, o) {
            if !name.is_empty() && end <= b.len() && b.len() - end <= 4 {
                return Some((name_id, window_id, name, o, end));
            }
        }
    }
    None
}

fn rewrite_page_list_props(b: &[u8], name_id: u32, window_id: u32, new_name: &str) -> Result<Vec<u8>, String> {
    let (_, _, _, len_at, end) = parse_page_list_props(b).ok_or("unrecognized PageListProperties")?;
    let old_len = u32_at(b, len_at).ok_or("corrupt PageListProperties")?;
    let enc = bstr_bytes(new_name);
    let new_len = u32_at(&enc, 0).unwrap();
    let mut out = b.to_vec();
    put_u32(&mut out, 4, name_id);
    put_u32(&mut out, 8, window_id);
    // In 6.3 there are two consecutive u32 byte-length fields (len_at - 4 and len_at).
    if len_at >= 4 && u32_at(&out, len_at - 4) == Some(old_len) {
        put_u32(&mut out, len_at - 4, new_len);
    }
    out.splice(len_at..end, enc);
    Ok(out)
}

/// Panels in a group or folder `dir` and, recursively, in its subfolders.
fn walk(
    streams: &BTreeMap<String, &[u8]>,
    dir: &str,
    group: &'static str,
    folders: &[String],
    window: Option<&(String, u32)>,
    count_objects: bool,
    out: &mut Vec<ScreenFile>,
) {
    let list = |name: &str| streams.get(&format!("{dir}/{name}")).map(|b| strings_in(b, 0)).unwrap_or_default();
    for panel in list("WindowList") {
        let pdir = format!("{dir}/{panel}");
        let Some((name, id)) = streams.get(&format!("{pdir}/WindowObject")).and_then(|b| window_object(b)) else { continue };
        let objects = if count_objects {
            streams.get(&format!("{pdir}/GraphicalObject")).and_then(|b| PanelObjects::parse_fast(b).ok()).map(|p| p.objects.len()).unwrap_or(0)
        } else {
            0
        };
        out.push(ScreenFile { group, folders: folders.to_vec(), name, id, window: window.cloned(), dir: pdir, objects });
    }
    for folder in list("FolderList") {
        let fdir = format!("{dir}/{folder}");
        let name = first_string_ref(streams, &format!("{fdir}/WindowEditorProperties")).unwrap_or_else(|| folder.clone());
        let mut inner = folders.to_vec();
        inner.push(name);
        walk(streams, &fdir, group, &inner, window, count_objects, out);
    }
}

fn collect_screens(streams: &BTreeMap<String, &[u8]>, count_objects: bool) -> Vec<ScreenFile> {
    let mut out = Vec::new();
    // Target component that holds the screens (`/Targets/Target 1/Component 1`).
    let Some(comp) = streams.keys().find_map(|p| p.split_once("/WindowList/BasePanelsList/").map(|(c, _)| c.to_owned())) else { return out };
    walk(streams, &format!("{comp}/WindowList/BasePanelsList"), BASE, &[], None, count_objects, &mut out);
    walk(streams, &format!("{comp}/WindowList/MasterPanelsNodeStorage"), MASTER, &[], None, count_objects, &mut out);
    let popups = format!("{comp}/PopupWindowList");
    for w in streams.get(&format!("{popups}/PopupWindows")).map(|b| strings_in(b, 0)).unwrap_or_default() {
        let wdir = format!("{popups}/{w}");
        let Some(props) = streams.get(&format!("{wdir}/PageListProperties")) else { continue };
        let name = strings_in(props, 0).into_iter().next().unwrap_or_else(|| w.clone());
        let window = (name, u32_at(props, 8).unwrap_or_default());
        walk(streams, &wdir, POPUP, &[], Some(&window), count_objects, &mut out);
    }
    out
}

/// Screen metadata without parsing `GraphicalObject` (`objects` = 0). Fast for `usage::scan` and lookups.
pub fn screen_metadata(streams: &BTreeMap<String, &[u8]>) -> Vec<ScreenFile> {
    collect_screens(streams, false)
}

/// Screens from a target's streams (paths using `/`). Each group is returned in `.vdz` order.
pub fn screens(streams: &BTreeMap<String, Vec<u8>>) -> Vec<ScreenFile> {
    let refs: BTreeMap<String, &[u8]> = streams.iter().map(|(k, v)| (k.clone(), v.as_slice())).collect();
    collect_screens(&refs, true)
}

/// Screens for `target_index` read selectively from `.SwxCF` (without reading images or other targets).
pub fn list_screens(cfb: &mut Cfb, target_index: usize, count_objects: bool) -> Vec<ScreenFile> {
    let raw = crate::vdz::target_screen_streams(cfb, target_index, count_objects);
    let refs: BTreeMap<String, &[u8]> = raw.iter().map(|(k, v)| (k.clone(), v.as_slice())).collect();
    collect_screens(&refs, count_objects)
}

fn norm_group(g: &str) -> Option<&'static str> {
    let l = g.trim().to_ascii_lowercase();
    if l.is_empty() {
        None
    } else if l == "base" || l == "base panels" || l.starts_with("base") {
        Some(BASE)
    } else if l == "master" || l == "master panels" || l.starts_with("master") {
        Some(MASTER)
    } else if l == "popup" || l == "popup windows" || l.starts_with("popup") {
        Some(POPUP)
    } else {
        None
    }
}

/// Looks up a screen by path (`BP:\Folder\Panel`, `Folder\Panel`, `Window\Panel`), unique panel name, or unique
/// popup window name. Optional `group`: `"base"`, `"master"`, `"popup"`, or the full group names.
pub fn find_screen<'a>(all: &'a [ScreenFile], group: Option<&str>, query: &str) -> Result<&'a ScreenFile, String> {
    let g_filter = match group {
        Some(g) => Some(norm_group(g).ok_or_else(|| format!("invalid group «{g}» (base, master, or popup)"))?),
        None => None,
    };
    let candidates: Vec<&ScreenFile> = all.iter().filter(|s| g_filter.is_none_or(|g| s.group == g)).collect();
    let mut w = query.trim();
    if w.len() >= 3 && w[..3].eq_ignore_ascii_case("BP:") {
        w = &w[3..];
    }
    let w = w.replace('/', "\\");
    let w = w.trim_matches('\\');

    // 1. Exact path within the group.
    let exact: Vec<&ScreenFile> = candidates.iter().copied().filter(|s| s.path().eq_ignore_ascii_case(w)).collect();
    if exact.len() == 1 {
        return Ok(exact[0]);
    }
    // 2. Panel name (unique).
    let by_name: Vec<&ScreenFile> = candidates.iter().copied().filter(|s| s.name.eq_ignore_ascii_case(w)).collect();
    if by_name.len() == 1 {
        return Ok(by_name[0]);
    }
    if by_name.len() > 1 {
        let paths: Vec<String> = by_name.iter().map(|s| format!("{} ({})", s.path(), s.group)).collect();
        return Err(format!("«{query}» is ambiguous, specify the path or group: {}", paths.join(", ")));
    }
    // 3. Popup window name (if it contains a single panel).
    let by_win: Vec<&ScreenFile> =
        candidates.iter().copied().filter(|s| s.window.as_ref().is_some_and(|(wn, _)| wn.eq_ignore_ascii_case(w))).collect();
    if by_win.len() == 1 {
        return Ok(by_win[0]);
    }
    if by_win.len() > 1 {
        let paths: Vec<String> = by_win.iter().map(|s| s.path()).collect();
        return Err(format!("popup window «{query}» has multiple panels, specify the path: {}", paths.join(", ")));
    }
    if candidates.is_empty() {
        return Err(format!("«{query}» does not exist: the target has no screens in that group"));
    }
    let avail: Vec<String> = candidates.iter().take(30).map(|s| s.path()).collect();
    let hint = vijeo_core::format_suggestions(w, candidates.iter().map(|s| s.path()));
    Err(format!("screen «{query}» not found (available: {}){hint}", avail.join(", ")))
}

// ---------------------------------------------------------------------------------------------------------------
// Offline reading of screen objects (`vdz_panel_objects`) with text resolution via LangManagerData
// ---------------------------------------------------------------------------------------------------------------

const MAX_STRINGS: usize = 40;

fn resolve_label_texts(labels: &hmi::LabelStorage, lang: Option<&LangTable>, out: &mut Vec<String>) {
    for l in &labels.labels {
        if let Some(list) = &l.texts {
            for item in &list.items {
                if !item.text.trim().is_empty() && !out.contains(&item.text) {
                    out.push(item.text.clone());
                }
            }
        } else if l.string_id != u32::MAX {
            if let Some(t) = lang.and_then(|lt| lt.text(l.string_id)) {
                if !t.trim().is_empty() && !out.iter().any(|x| x == t) {
                    out.push(t.to_owned());
                }
            }
        }
    }
}

/// Resolves texts stored by `string_id` in `LangManagerData` according to the object class in `.SwxCF`.
fn resolved_class_texts(n: &Node, lang: Option<&LangTable>) -> Vec<String> {
    let mut out = Vec::new();
    let Some(lang) = lang else { return out };
    let data = n.class_data();
    match n.kind().as_str() {
        "Text" => {
            if let Ok(t) = shapes::Text::parse(data) {
                if t.languages.is_none() && t.string_id != u32::MAX {
                    if let Some(s) = lang.text(t.string_id) {
                        if !s.trim().is_empty() {
                            out.push(s.to_owned());
                        }
                    }
                }
            } else if data.len() >= 50 && data.get(..4) == Some(&10u32.to_le_bytes()[..]) {
                let save_flags = data.get(50..54).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0);
                if save_flags & 1 == 0 {
                    let id = u32::from_le_bytes(data[46..50].try_into().unwrap());
                    if id != u32::MAX {
                        if let Some(s) = lang.text(id) {
                            if !s.trim().is_empty() {
                                out.push(s.to_owned());
                            }
                        }
                    }
                }
            }
        }
        "Switch" => {
            if let Ok(s) = switch::Switch::parse(data) {
                resolve_label_texts(&s.labels, Some(lang), &mut out);
            }
        }
        "Lamp" => {
            if let Ok(l) = lamp::Lamp::parse(data) {
                resolve_label_texts(&l.labels, Some(lang), &mut out);
            }
        }
        "DataDisplay" => {
            if let Ok(d) = display::DataDisplay::parse(data) {
                if let Some(num) = &d.numeric {
                    if num.unit_texts.is_none() && num.unit_id != u32::MAX {
                        if let Some(s) = lang.text(num.unit_id) {
                            if !s.trim().is_empty() {
                                out.push(s.to_owned());
                            }
                        }
                    }
                }
                resolve_label_texts(&d.labels, Some(lang), &mut out);
            }
        }
        _ => {}
    }
    out
}

/// Extracts variables and clean text strings from an object's own strings (prepending resolved texts from
/// `LangManagerData`).
fn classify_offline(resolved: Vec<String>, raw_strings: Vec<String>) -> (Vec<String>, Vec<String>) {
    let mut vars: Vec<String> = Vec::new();
    for s in &raw_strings {
        if let Some(v) = s.strip_prefix("TagDB.") {
            let clean = v.split(['.', '(', ' ', ')', ';', '=', '!', '<', '>', '+', '-', '*', '/']).next();
            let _ = clean;
            if !vars.iter().any(|x| x == v) {
                vars.push(v.to_owned());
            }
        }
    }
    let mut texts: Vec<String> = Vec::new();
    for s in resolved {
        if !s.trim().is_empty() && !texts.contains(&s) {
            texts.push(s);
        }
    }
    let mut priority: Vec<String> = Vec::new();
    let mut rest: Vec<String> = Vec::new();
    for s in raw_strings {
        let internal = s.starts_with("TagDB.") || s.contains("{T,") || s.contains("{F,") || vars.contains(&s);
        if !internal && !s.trim().is_empty() && !texts.contains(&s) {
            if s.starts_with("interlock=")
                || s.starts_with("visibility=")
                || s.starts_with("alarm_group=")
                || s.starts_with("touch=")
                || s.starts_with("action=")
            {
                if !priority.contains(&s) {
                    priority.push(s);
                }
            } else if !rest.contains(&s) {
                rest.push(s);
            }
        }
    }
    texts.extend(rest);
    if texts.len() + priority.len() > MAX_STRINGS {
        texts.truncate(MAX_STRINGS.saturating_sub(priority.len()));
    }
    texts.extend(priority);
    (texts, vars)
}

fn smart_tail_offline(n: &Node) -> Option<Result<smartobj::Tail, String>> {
    let Node::Group { tail, .. } = n else { return None };
    let is_smart = n.kind() == "SmartObject" || smartobj::item_id(n).is_some();
    if !is_smart {
        return None;
    }
    let v = n.class_data().get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))?;
    Some(smartobj::Tail::parse(v, tail))
}

fn describe_smart_props_offline(
    t: &smartobj::Tail,
    lang: Option<&LangTable>,
    alarm_groups: &[(u32, String)],
) -> Vec<SmartProperty> {
    let base = smartobj::describe_with(t, |id| {
        alarm_groups.iter().find(|(gid, _)| *gid == id).map(|(_, name)| name.clone())
    });
    t.props
        .iter()
        .zip(base)
        .map(|(p, (name, kind, label, mut value, options))| {
            if value.is_empty() {
                if let smartobj::PropValue::Texts { string_id, texts: None } = &p.value {
                    if *string_id != u32::MAX {
                        if let Some(txt) = lang.and_then(|l| l.text(*string_id)) {
                            value = txt.to_owned();
                        }
                    }
                }
            }
            SmartProperty { label: label.filter(|l| *l != name), name, kind, value, options }
        })
        .collect()
}

fn node_to_panel_object(
    n: &Node,
    prefix: &str,
    lang: Option<&LangTable>,
    alarm_groups: &[(u32, String)],
) -> PanelObject {
    let path = if prefix.is_empty() { n.name() } else { format!("{prefix}/{}", n.name()) };
    let r = n.rect();
    let mut kind = n.kind();
    let (strings, variables, smart_object, properties) = match smart_tail_offline(n) {
        Some(Ok(t)) => {
            kind = "SmartObject".into();
            let vars = t.props.iter().filter_map(|p| p.variable()).collect();
            (Vec::new(), vars, smartobj::item_id(n), describe_smart_props_offline(&t, lang, alarm_groups))
        }
        Some(Err(e)) => {
            kind = "SmartObject".into();
            tracing::warn!(object = %path, "failed to read smart object properties: {e}");
            (Vec::new(), Vec::new(), smartobj::item_id(n), Vec::new())
        }
        None => {
            let resolved = resolved_class_texts(n, lang);
            let (s, v) = classify_offline(resolved, n.strings());
            (s, v, None, Vec::new())
        }
    };
    PanelObject {
        smart_object,
        properties,
        children: n.children().iter().map(|(_, c)| node_to_panel_object(c, &path, lang, alarm_groups)).collect(),
        path,
        name: n.name(),
        kind,
        left: r[0],
        top: r[1],
        width: r[2] - r[0] + 1,
        height: r[3] - r[1] + 1,
        strings,
        variables,
    }
}

fn count_panel_objects(objs: &[PanelObject]) -> usize {
    objs.iter().map(|o| 1 + count_panel_objects(&o.children)).sum()
}

fn node_has_smart_object(n: &Node) -> bool {
    if n.kind() == "SmartObject" || smartobj::item_id(n).is_some() {
        return true;
    }
    n.children().iter().any(|(_, c)| node_has_smart_object(c))
}

fn load_screen_alarm_groups(cfb: &mut Cfb, target_index: usize, screen_dir: &str) -> Vec<(u32, String)> {
    let Some(t) = crate::swx::stream(cfb, "/Services/TagDatabase") else { return Vec::new() };
    let Some(ns) = crate::swx::stream(cfb, "/Services/NameServer") else { return Vec::new() };
    let Ok(mut db) = crate::tagdb::TagDb::parse(t, ns) else { return Vec::new() };
    if db.select(target_index).is_err() {
        return Vec::new();
    }
    let comp_dir = screen_dir
        .split_once("/WindowList/")
        .or_else(|| screen_dir.split_once("/PopupWindowList/"))
        .map(|(c, _)| c)
        .unwrap_or(screen_dir);
    smartobj::alarm_group_name_ids_with_cfb(cfb, comp_dir, &db)
}

/// Converts a panel's `GraphicalObject` stream into [`PanelObject`] items, resolving `string_id` texts with `lang`.
pub fn parse_panel_objects(graphical: &[u8], lang: Option<&LangTable>) -> Result<Vec<PanelObject>, String> {
    parse_panel_objects_with_alarm_groups(graphical, lang, &[])
}

/// Same as [`parse_panel_objects`], also resolving on-disk SmartObject `PropValue::AlarmGroup` IDs
/// using `alarm_groups` (`(name_id, group_name)`).
pub fn parse_panel_objects_with_alarm_groups(
    graphical: &[u8],
    lang: Option<&LangTable>,
    alarm_groups: &[(u32, String)],
) -> Result<Vec<PanelObject>, String> {
    let parsed = PanelObjects::parse_fast(graphical)?;
    Ok(parsed
        .objects
        .iter()
        .map(|(_, n)| node_to_panel_object(n, "", lang, alarm_groups))
        .collect())
}

/// Reads the objects of any panel (base, master, or popup window) directly from `.SwxCF`, without Vijeo,
/// resolving texts by `string_id` via `LangManagerData` and SmartObject alarm group IDs via `TagDatabase` / `AlarmUnitManager`.
pub fn read_panel_objects(cfb: &mut Cfb, target_index: usize, group: Option<&str>, panel: &str) -> Result<ReadPanelResult, String> {
    let all = list_screens(cfb, target_index, false);
    let mut screen = find_screen(&all, group, panel)?.clone();
    let lang = crate::langdb::load(cfb, target_index).and_then(|(_, r)| r.ok());
    let go_path = format!("{}/GraphicalObject", screen.dir);
    let objects = match crate::swx::stream(cfb, &go_path) {
        Some(bytes) => {
            let parsed = PanelObjects::parse_fast(&bytes)?;
            let alarm_groups = if parsed.objects.iter().any(|(_, n)| node_has_smart_object(n)) {
                load_screen_alarm_groups(cfb, target_index, &screen.dir)
            } else {
                Vec::new()
            };
            parsed
                .objects
                .iter()
                .map(|(_, n)| node_to_panel_object(n, "", lang.as_ref(), &alarm_groups))
                .collect()
        }
        None => Vec::new(),
    };
    screen.objects = objects.len();
    let count = count_panel_objects(&objects);
    Ok(ReadPanelResult { screen, count, objects })
}

// ---------------------------------------------------------------------------------------------------------------
// Offline lifecycle for screens and folders (NameServer + WindowList/FolderList + WindowObject + WEP)
// ---------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct NsNode {
    group: u32,
    kind: u16,
    entries: Vec<(u32, String)>,
    children: Vec<NsNode>,
}

#[derive(Debug, Clone)]
struct NsTree {
    roots: Vec<NsNode>,
    counter: u32,
}

impl NsTree {
    fn parse(b: &[u8]) -> Result<Self, String> {
        fn parse_node(b: &[u8], mut i: usize, depth: usize) -> Result<(NsNode, usize), String> {
            if depth > 64 || u16_at(b, i) != Some(1) {
                return Err(format!("NameServer: invalid node at {i:#x}"));
            }
            let group = u32_at(b, i + 2).ok_or("truncated NameServer")?;
            let kind = u16_at(b, i + 6).ok_or("truncated NameServer")?;
            let n = u16_at(b, i + 8).ok_or("truncated NameServer")? as usize;
            i += 10;
            let mut entries = Vec::with_capacity(n);
            for _ in 0..n {
                let id = u32_at(b, i).ok_or("NameServer: truncated entry")?;
                let (name, end) = bstr_at(b, i + 4).ok_or("NameServer: invalid name")?;
                entries.push((id, name));
                i = end;
            }
            let kids = u16_at(b, i).ok_or("NameServer: truncated child count")? as usize;
            i += 2;
            let mut children = Vec::with_capacity(kids);
            for _ in 0..kids {
                let (child, next) = parse_node(b, i, depth + 1)?;
                children.push(child);
                i = next;
            }
            Ok((NsNode { group, kind, entries, children }, i))
        }
        if u16_at(b, 0) != Some(1) {
            return Err("NameServer: unrecognized header".into());
        }
        let nroots = u16_at(b, 2).ok_or("truncated NameServer")? as usize;
        let mut i = 4;
        let mut roots = Vec::with_capacity(nroots);
        for _ in 0..nroots {
            let (node, next) = parse_node(b, i, 0)?;
            roots.push(node);
            i = next;
        }
        let counter = u32_at(b, i).ok_or("NameServer: truncated final counter")?;
        Ok(NsTree { roots, counter })
    }

    fn encode(&self) -> Vec<u8> {
        fn write_node(n: &NsNode, out: &mut Vec<u8>) {
            out.extend_from_slice(&1u16.to_le_bytes());
            out.extend_from_slice(&n.group.to_le_bytes());
            out.extend_from_slice(&n.kind.to_le_bytes());
            out.extend_from_slice(&(n.entries.len() as u16).to_le_bytes());
            for (id, name) in &n.entries {
                out.extend_from_slice(&id.to_le_bytes());
                out.extend_from_slice(&bstr_bytes(name));
            }
            out.extend_from_slice(&(n.children.len() as u16).to_le_bytes());
            for c in &n.children {
                write_node(c, out);
            }
        }
        let mut out = Vec::new();
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&(self.roots.len() as u16).to_le_bytes());
        for r in &self.roots {
            write_node(r, &mut out);
        }
        out.extend_from_slice(&self.counter.to_le_bytes());
        out
    }

    fn alloc_id(&mut self) -> u32 {
        self.counter += 1;
        self.counter
    }

    fn find_group_mut(&mut self, group_id: u32) -> Option<&mut NsNode> {
        fn go(n: &mut NsNode, group_id: u32) -> Option<&mut NsNode> {
            if n.group == group_id {
                return Some(n);
            }
            for c in &mut n.children {
                if let Some(hit) = go(c, group_id) {
                    return Some(hit);
                }
            }
            None
        }
        for r in &mut self.roots {
            if let Some(hit) = go(r, group_id) {
                return Some(hit);
            }
        }
        None
    }

    fn rename_entry(&mut self, id: u32, new_name: &str) -> bool {
        fn go(n: &mut NsNode, id: u32, new_name: &str) -> bool {
            for (eid, name) in &mut n.entries {
                if *eid == id {
                    *name = new_name.to_owned();
                    return true;
                }
            }
            n.children.iter_mut().any(|c| go(c, id, new_name))
        }
        self.roots.iter_mut().any(|r| go(r, id, new_name))
    }

    fn add_entry(&mut self, group_id: u32, name: &str) -> Result<u32, String> {
        let id = self.alloc_id();
        let node = self.find_group_mut(group_id).ok_or_else(|| format!("NameServer: missing group {group_id:#x}"))?;
        node.entries.push((id, name.to_owned()));
        Ok(id)
    }

    fn remove_entry(&mut self, id: u32) -> bool {
        fn go(n: &mut NsNode, id: u32) -> bool {
            let before = n.entries.len();
            n.entries.retain(|(eid, _)| *eid != id);
            if n.entries.len() != before {
                return true;
            }
            n.children.iter_mut().any(|c| go(c, id))
        }
        self.roots.iter_mut().any(|r| go(r, id))
    }

    fn add_child_group(&mut self, parent_group_id: u32, folder_name: &str) -> Result<(u32, u32), String> {
        let child_group = self.alloc_id();
        let name_id = self.alloc_id();
        let parent = self.find_group_mut(parent_group_id).ok_or_else(|| format!("NameServer: missing parent group {parent_group_id:#x}"))?;
        let kind = parent.kind;
        parent.entries.push((name_id, folder_name.to_owned()));
        parent.children.push(NsNode { group: child_group, kind, entries: Vec::new(), children: Vec::new() });
        Ok((child_group, name_id))
    }

    /// Creates a child `NsNode` under `parent_group_id` (used by popup windows to hold their inner panel names)
    /// and registers `initial_panel_name` inside it. Returns `(child_group, panel_name_id)`.
    fn add_panel_group(&mut self, parent_group_id: u32, initial_panel_name: &str) -> Result<(u32, u32), String> {
        let child_group = self.alloc_id();
        let name_id = self.alloc_id();
        let parent = self.find_group_mut(parent_group_id).ok_or_else(|| format!("NameServer: missing parent group {parent_group_id:#x}"))?;
        let kind = parent.kind;
        parent.children.push(NsNode {
            group: child_group,
            kind,
            entries: vec![(name_id, initial_panel_name.to_owned())],
            children: Vec::new(),
        });
        Ok((child_group, name_id))
    }

    fn remove_group(&mut self, group_id: u32) -> bool {
        fn go(n: &mut NsNode, group_id: u32) -> bool {
            let before = n.children.len();
            n.children.retain(|c| c.group != group_id);
            if n.children.len() != before {
                return true;
            }
            n.children.iter_mut().any(|c| go(c, group_id))
        }
        self.roots.iter_mut().any(|r| go(r, group_id))
    }
}

/// Name list `u32 count | count × BSTR | tail` (`WindowList`, `FolderList`).
fn parse_name_list(b: &[u8]) -> Result<(Vec<String>, Vec<u8>), String> {
    let n = u32_at(b, 0).ok_or("empty list")? as usize;
    let mut p = 4;
    let mut items = Vec::with_capacity(n);
    for _ in 0..n {
        let (s, end) = bstr_at(b, p).ok_or("invalid entry in screen/folder list")?;
        items.push(s);
        p = end;
    }
    Ok((items, b[p..].to_vec()))
}

fn encode_name_list(items: &[String], tail: &[u8]) -> Vec<u8> {
    let mut out = (items.len() as u32).to_le_bytes().to_vec();
    for s in items {
        out.extend_from_slice(&bstr_bytes(s));
    }
    if tail.is_empty() {
        out.push(0);
    } else {
        out.extend_from_slice(tail);
    }
    out
}

/// `PopupWindows` list: `u8 prefix (1) | u32 count | count × BSTR | tail`.
fn parse_popup_list(b: &[u8]) -> Result<(u8, Vec<String>, Vec<u8>), String> {
    let prefix = *b.first().ok_or("empty PopupWindows")?;
    let (items, tail) = parse_name_list(&b[1..])?;
    Ok((prefix, items, tail))
}

fn encode_popup_list(prefix: u8, items: &[String], tail: &[u8]) -> Vec<u8> {
    let mut out = vec![prefix];
    out.extend_from_slice(&encode_name_list(items, tail));
    out
}

/// Offset of the `next_panel_storage_counter` field in `WindowEditorProperties`:
/// - `BasePanelsList` / `MasterPanelsNodeStorage` / `UniqueNameK` (79 B): fixed offset `0x42` (66).
/// - `FolderN` (≥87 B): `BSTR name` at `+58`, followed by `u32 name_id`, then `u32 counter` 4 bytes later.
fn wep_panel_counter_offset(b: &[u8], is_folder: bool) -> Result<usize, String> {
    if !is_folder {
        if b.len() < 0x46 {
            return Err("WindowEditorProperties too short".into());
        }
        if b.len() > 79 && u16_at(b, 56) == Some(4) && bstr_at(b, 58).is_some() {
            return Err("WindowEditorProperties belongs to a folder (refusing to overwrite +0x42)".into());
        }
        return Ok(0x42);
    }
    let (_, name_end) = bstr_at(b, 58).ok_or("folder WindowEditorProperties missing name at +58")?;
    let counter_at = name_end + 4;
    if counter_at + 4 > b.len() {
        return Err("truncated folder WindowEditorProperties".into());
    }
    Ok(counter_at)
}

/// Rewrites the folder name BSTR at `+58` in `FolderN/WindowEditorProperties`, returning `(updated_bytes, name_id)`.
/// Also recovers a folder WEP whose BSTR payload was previously corrupted at `+0x42` as long as its byte-length header
/// and 17-byte tail (`u32 name_id | u32 counter | 9 B`) remain intact.
fn rewrite_folder_wep(b: &[u8], new_name: &str) -> Result<(Vec<u8>, u32), String> {
    if b.len() < 58 + 4 + 17 || u16_at(b, 56) != Some(4) {
        return Err("unrecognized folder WindowEditorProperties".into());
    }
    let name_end = if let Some((_, end)) = bstr_at(b, 58) {
        end
    } else {
        let raw_len = u32_at(b, 58).ok_or("folder WindowEditorProperties missing BSTR length")? as usize;
        let end = 62usize.checked_add(raw_len).ok_or("corrupt folder WindowEditorProperties length")?;
        if raw_len == 0 || (raw_len >= 2 && raw_len.is_multiple_of(2) && end + 17 == b.len()) {
            end
        } else {
            return Err("folder WindowEditorProperties has unrecoverable name field".into());
        }
    };
    let name_id = u32_at(b, name_end).ok_or("truncated folder WindowEditorProperties (missing name_id)")?;
    let mut out = Vec::with_capacity(b.len() + 32);
    out.extend_from_slice(&b[..58]);
    out.extend_from_slice(&bstr_bytes(new_name));
    out.extend_from_slice(&b[name_end..]);
    Ok((out, name_id))
}

/// Builds `FolderN/WindowEditorProperties` in the exact Vijeo 6.3 format (`McpCarpetas.vdz`).
fn build_folder_wep(ns_group: u32, parent_ns_group: u32, folder_name: &str, name_id: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(96);
    out.extend_from_slice(&ns_group.to_le_bytes()); // +0
    out.extend_from_slice(&parent_ns_group.to_le_bytes()); // +4
    out.extend_from_slice(&1u32.to_le_bytes()); // +8
    out.extend_from_slice(&10u32.to_le_bytes()); // +12
    out.extend_from_slice(&10u32.to_le_bytes()); // +16
    out.extend_from_slice(&20u32.to_le_bytes()); // +20
    out.extend_from_slice(&20u32.to_le_bytes()); // +24
    out.extend_from_slice(&1u32.to_le_bytes()); // +28
    out.extend_from_slice(&0u32.to_le_bytes()); // +32
    out.extend_from_slice(&1u32.to_le_bytes()); // +36
    out.extend_from_slice(&0u32.to_le_bytes()); // +40
    out.extend_from_slice(&1u32.to_le_bytes()); // +44
    out.extend_from_slice(&1u32.to_le_bytes()); // +48
    out.extend_from_slice(&0u32.to_le_bytes()); // +52
    out.extend_from_slice(&4u16.to_le_bytes()); // +56
    out.extend_from_slice(&bstr_bytes(folder_name)); // +58
    out.extend_from_slice(&name_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // next_panel_storage_counter = 0
    out.extend_from_slice(&[0u8; 8]);
    out.push(0);
    out
}

fn target_component_dir(cfb: &mut Cfb, target_index: usize) -> Result<String, String> {
    let storage = crate::swx::target_storages(cfb).into_iter().nth(target_index).ok_or_else(|| format!("target #{target_index} does not exist"))?;
    let base = format!("/Targets/{storage}");
    let walk = cfb.walk_storage(&base).map_err(|e| format!("failed to read {base}: {e}"))?;
    walk.filter(|e| e.is_stream())
        .map(|e| e.path().to_string_lossy().replace('\\', "/"))
        .find_map(|p| p.split_once("/WindowList/BasePanelsList/").map(|(c, _)| c.to_owned()))
        .ok_or_else(|| format!("target «{storage}» has no WindowList/BasePanelsList"))
}

fn load_ns(cfb: &mut Cfb) -> Result<NsTree, String> {
    let raw = crate::swx::stream(cfb, "/Services/NameServer").ok_or(".SwxCF is missing /Services/NameServer")?;
    NsTree::parse(&raw)
}

fn save_ns(cfb: &mut Cfb, ns: &NsTree) -> Result<(), String> {
    crate::swx::write_stream(cfb, "/Services/NameServer", &ns.encode()).map_err(|e| e.to_string())
}

fn check_screen_identifier(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() || name.len() > 128 {
        return Err("screen name cannot be empty or exceed 128 bytes".into());
    }
    let mut chars = name.chars();
    let first = chars.next().unwrap();
    if !(first.is_alphabetic() || first == '_') {
        return Err(format!("invalid screen name «{name}»: must start with a letter or '_'"));
    }
    if !chars.all(|c| c.is_alphanumeric() || c == '_') {
        return Err(format!("invalid screen name «{name}»: only letters, digits, or '_' are allowed"));
    }
    Ok(name)
}

/// Searches offline for references to any of `panel_ids` across the target's screens (`ChangePanel`,
/// `PopupOpen`, `PopupOpenCentered`, `PopupClose` actions on switches) and `ActionsManagerStream`.
pub fn panel_id_references(cfb: &mut Cfb, target_index: usize, panel_ids: &[u32]) -> Vec<String> {
    if panel_ids.is_empty() {
        return Vec::new();
    }
    let id_strs: Vec<String> = panel_ids.iter().map(u32::to_string).collect();
    let p_tags: Vec<String> = panel_ids.iter().map(|id| format!("P{id}")).collect();
    let all = list_screens(cfb, target_index, false);
    let mut refs = Vec::new();

    for s in &all {
        // A button inside the panel itself does not count as an external reference.
        if panel_ids.contains(&s.id) {
            continue;
        }
        let Some(bytes) = crate::swx::stream(cfb, &format!("{}/GraphicalObject", s.dir)) else { continue };
        let Ok(parsed) = PanelObjects::parse_fast(&bytes) else { continue };
        for (obj_path, node) in parsed.walk() {
            if node.kind() != "Switch" {
                continue;
            }
            let Ok(sw) = switch::Switch::parse(node.class_data()) else { continue };
            let mut check_ops = |when: &str, acts: &[action::Action]| {
                for a in acts {
                    let target_id = match &a.op {
                        action::Op::ChangePanel(t) | action::Op::PopupOpen { target: t, .. } | action::Op::PopupOpenCentered(t) | action::Op::PopupClose(t) => Some(t.as_str()),
                        _ => None,
                    };
                    if let Some(tid) = target_id {
                        if id_strs.iter().any(|x| x == tid) || p_tags.iter().any(|x| x == tid) {
                            refs.push(format!("{} › Switch «{obj_path}» ({when})", s.label()));
                        }
                    }
                }
            };
            check_ops("WhenTouch", &sw.on_touch);
            check_ops("WhenRelease", &sw.on_release);
            check_ops("WhileTouch", &sw.while_pressed);
        }
    }
    refs.sort();
    refs.dedup();
    refs
}

/// Renames a base panel, master panel, or popup window (or inner popup panel) directly in `.SwxCF`,
/// without opening Vijeo. `PanelID`/`WindowID` stays unchanged, so actions opening it remain valid.
pub fn rename_panel(cfb: &mut Cfb, target_index: usize, group: Option<&str>, panel: &str, new_name: &str) -> Result<RenamedScreen, String> {
    let new_name = check_screen_identifier(new_name)?;
    let all = list_screens(cfb, target_index, false);
    let target = find_screen(&all, group, panel)?.clone();

    // If this is a popup and the user passed the popup window name (not `Window\Panel`), rename the window.
    let renaming_popup_window = target.group == POPUP
        && target.window.as_ref().is_some_and(|(wn, _)| wn.eq_ignore_ascii_case(panel.trim()));

    if renaming_popup_window {
        let (old_win, win_id) = target.window.clone().unwrap();
        if old_win == new_name {
            return Err(format!("popup window «{old_win}» is already named that"));
        }
        if all.iter().any(|s| s.group == POPUP && s.window.as_ref().is_some_and(|(wn, id)| *id != win_id && wn.eq_ignore_ascii_case(new_name))) {
            return Err(format!("a popup window named «{new_name}» already exists"));
        }
        let wdir = target.dir.rsplit_once('/').map(|(p, _)| p).ok_or("invalid popup path")?;
        let props_path = format!("{wdir}/PageListProperties");
        let raw = crate::swx::stream(cfb, &props_path).ok_or("missing PageListProperties for popup window")?;
        let (name_id, _, _, _, _) = parse_page_list_props(&raw).ok_or("unrecognized PageListProperties")?;
        let updated = rewrite_page_list_props(&raw, name_id, win_id, new_name)?;
        let mut ns = load_ns(cfb)?;
        if !ns.rename_entry(name_id, new_name) {
            return Err(format!("NameServer does not contain entry {name_id} for «{old_win}»"));
        }
        crate::swx::write_stream(cfb, &props_path, &updated).map_err(|e| e.to_string())?;
        save_ns(cfb, &ns)?;
        return Ok(RenamedScreen {
            group: POPUP.to_owned(),
            old_path: old_win,
            path: new_name.to_owned(),
            name: new_name.to_owned(),
            id: win_id,
        });
    }

    if target.name == new_name {
        return Err(format!("«{}» is already named that", target.path()));
    }
    if all.iter().any(|s| s.group == target.group && s.dir != target.dir && s.name.eq_ignore_ascii_case(new_name)) {
        return Err(format!("a screen named «{new_name}» already exists in {}", target.group));
    }
    let wo_path = format!("{}/WindowObject", target.dir);
    let raw = crate::swx::stream(cfb, &wo_path).ok_or("missing WindowObject for panel")?;
    let (name_id, _, panel_id, _) = parse_window_object(&raw).ok_or("unrecognized WindowObject")?;
    let updated = rewrite_window_object(&raw, name_id, new_name, panel_id)?;
    let mut ns = load_ns(cfb)?;
    if !ns.rename_entry(name_id, new_name) {
        return Err(format!("NameServer does not contain entry {name_id} for «{}»", target.name));
    }
    crate::swx::write_stream(cfb, &wo_path, &updated).map_err(|e| e.to_string())?;
    save_ns(cfb, &ns)?;

    let mut new_screen = target.clone();
    new_screen.name = new_name.to_owned();
    Ok(RenamedScreen {
        group: target.group.to_owned(),
        old_path: target.path(),
        path: new_screen.path(),
        name: new_name.to_owned(),
        id: panel_id,
    })
}

/// Deletes a base panel, master panel, or popup window from `.SwxCF`, without opening Vijeo.
/// Refuses if any button action targets its `PanelID`, unless `force = true`.
pub fn delete_panel(cfb: &mut Cfb, target_index: usize, group: Option<&str>, panel: &str, force: bool) -> Result<DeletedScreen, String> {
    let all = list_screens(cfb, target_index, false);
    let target = find_screen(&all, group, panel)?.clone();

    let deleting_popup_window = target.group == POPUP
        && target.window.as_ref().is_some_and(|(wn, _)| wn.eq_ignore_ascii_case(panel.trim()));

    if target.group == BASE && all.iter().filter(|s| s.group == BASE).count() <= 1 {
        return Err(format!("«{}» is the only base panel in the target", target.path()));
    }

    let check_ids: Vec<u32> = if deleting_popup_window {
        let win_id = target.window.as_ref().unwrap().1;
        all.iter().filter(|s| s.group == POPUP && s.window.as_ref().is_some_and(|(_, id)| *id == win_id)).map(|s| s.id).collect()
    } else {
        vec![target.id]
    };

    let refs = panel_id_references(cfb, target_index, &check_ids);
    if !refs.is_empty() && !force {
        return Err(format!("«{}» is referenced in {} location(s): {} (pass force=true to delete anyway)", target.path(), refs.len(), refs.join("; ")));
    }

    let mut ns = load_ns(cfb)?;
    if deleting_popup_window {
        let (win_name, win_id) = target.window.clone().unwrap();
        let wdir = target.dir.rsplit_once('/').map(|(p, _)| p.to_owned()).ok_or("invalid popup path")?;
        let (popups_dir, storage_name) = wdir.rsplit_once('/').ok_or("invalid PopupWindowList path")?;
        if let Some(props) = crate::swx::stream(cfb, &format!("{wdir}/PageListProperties")) {
            if let Some((nid, _, _, _, _)) = parse_page_list_props(&props) {
                ns.remove_entry(nid);
            }
        }
        if let Some(wep) = crate::swx::stream(cfb, &format!("{wdir}/WindowEditorProperties")) {
            if let Some(grp) = u32_at(&wep, 0) {
                ns.remove_group(grp);
            }
        }
        for s in all.iter().filter(|s| s.dir.starts_with(&format!("{wdir}/"))) {
            if let Some(wo) = crate::swx::stream(cfb, &format!("{}/WindowObject", s.dir)) {
                if let Some((nid, _, _, _)) = parse_window_object(&wo) {
                    ns.remove_entry(nid);
                }
            }
        }
        let pw_path = format!("{popups_dir}/PopupWindows");
        let pw_raw = crate::swx::stream(cfb, &pw_path).ok_or("missing PopupWindows")?;
        let (prefix, mut items, tail) = parse_popup_list(&pw_raw)?;
        items.retain(|x| x != storage_name);
        crate::swx::write_stream(cfb, &pw_path, &encode_popup_list(prefix, &items, &tail)).map_err(|e| e.to_string())?;
        cfb.remove_storage_all(&wdir).map_err(|e| format!("failed to remove {wdir}: {e}"))?;
        save_ns(cfb, &ns)?;
        return Ok(DeletedScreen { group: POPUP.to_owned(), path: win_name.clone(), name: win_name, id: win_id, dangling_references: refs });
    }

    let (parent_dir, storage_name) = target.dir.rsplit_once('/').ok_or("invalid panel path")?;
    if let Some(wo) = crate::swx::stream(cfb, &format!("{}/WindowObject", target.dir)) {
        if let Some((nid, _, _, _)) = parse_window_object(&wo) {
            ns.remove_entry(nid);
        }
    }
    let wl_path = format!("{parent_dir}/WindowList");
    let wl_raw = crate::swx::stream(cfb, &wl_path).ok_or("missing parent WindowList")?;
    let (mut items, tail) = parse_name_list(&wl_raw)?;
    items.retain(|x| x != storage_name);
    crate::swx::write_stream(cfb, &wl_path, &encode_name_list(&items, &tail)).map_err(|e| e.to_string())?;
    cfb.remove_storage_all(&target.dir).map_err(|e| format!("failed to remove {}: {e}", target.dir))?;
    save_ns(cfb, &ns)?;

    Ok(DeletedScreen { group: target.group.to_owned(), path: target.path(), name: target.name, id: target.id, dangling_references: refs })
}

/// Resolves (and optionally creates) `folder_path` under `BasePanelsList`, returning its storage path
/// (`…/BasePanelsList/Folder0/...`) and whether it is a folder (`true`) or the root (`false`).
fn resolve_or_create_folder(cfb: &mut Cfb, comp: &str, folder_path: &str, create_missing: bool) -> Result<(String, bool), String> {
    let base_dir = format!("{comp}/WindowList/BasePanelsList");
    let segs: Vec<&str> = folder_path.trim().split(['\\', '/']).map(str::trim).filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        return Ok((base_dir, false));
    }
    let mut cur_dir = base_dir;
    for seg in segs {
        check_screen_identifier(seg)?;
        let fl_path = format!("{cur_dir}/FolderList");
        let (mut folders, fl_tail) = match crate::swx::stream(cfb, &fl_path) {
            Some(raw) => parse_name_list(&raw)?,
            None => (Vec::new(), vec![0]),
        };
        let mut hit = None;
        for fstorage in &folders {
            let fdir = format!("{cur_dir}/{fstorage}");
            if let Some(wep) = crate::swx::stream(cfb, &format!("{fdir}/WindowEditorProperties")) {
                if let Some((fname, _)) = bstr_at(&wep, 58) {
                    if fname.eq_ignore_ascii_case(seg) {
                        hit = Some(fdir);
                        break;
                    }
                }
            }
        }
        if let Some(fdir) = hit {
            cur_dir = fdir;
            continue;
        }
        if !create_missing {
            return Err(format!("panel folder «{seg}» does not exist in «{folder_path}»"));
        }
        // Create a new FolderN under cur_dir.
        let next_idx = folders
            .iter()
            .filter_map(|s| s.strip_prefix("Folder").and_then(|n| n.parse::<u32>().ok()))
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);
        let new_storage = format!("Folder{next_idx}");
        let new_dir = format!("{cur_dir}/{new_storage}");
        let parent_wep = crate::swx::stream(cfb, &format!("{cur_dir}/WindowEditorProperties")).ok_or_else(|| format!("missing WindowEditorProperties in {cur_dir}"))?;
        let parent_ns_group = u32_at(&parent_wep, 0).ok_or("parent WindowEditorProperties missing NameServer group")?;
        let mut ns = load_ns(cfb)?;
        let (child_group, name_id) = ns.add_child_group(parent_ns_group, seg)?;
        cfb.create_storage(&new_dir).map_err(|e| format!("failed to create {new_dir}: {e}"))?;
        crate::swx::write_stream(cfb, &format!("{new_dir}/Version"), &12u32.to_le_bytes()).map_err(|e| e.to_string())?;
        crate::swx::write_stream(cfb, &format!("{new_dir}/WindowList"), &encode_name_list(&[], &[0])).map_err(|e| e.to_string())?;
        crate::swx::write_stream(cfb, &format!("{new_dir}/FolderList"), &encode_name_list(&[], &[0])).map_err(|e| e.to_string())?;
        crate::swx::write_stream(cfb, &format!("{new_dir}/WindowEditorProperties"), &build_folder_wep(child_group, parent_ns_group, seg, name_id))
            .map_err(|e| e.to_string())?;
        folders.push(new_storage);
        crate::swx::write_stream(cfb, &fl_path, &encode_name_list(&folders, &fl_tail)).map_err(|e| e.to_string())?;
        save_ns(cfb, &ns)?;
        cur_dir = new_dir;
    }
    Ok((cur_dir, true))
}

/// Creates a folder (or nested hierarchy `A\B`) inside `Base Panels` in `.SwxCF`, without opening Vijeo.
pub fn create_folder(cfb: &mut Cfb, target_index: usize, path: &str) -> Result<CreatedFolder, String> {
    let segs: Vec<&str> = path.trim().split(['\\', '/']).map(str::trim).filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        return Err("folder path is empty".into());
    }
    let comp = target_component_dir(cfb, target_index)?;
    let norm = segs.join("\\");
    let (storage_dir, _) = resolve_or_create_folder(cfb, &comp, &norm, true)?;
    Ok(CreatedFolder { path: norm, name: segs.last().unwrap().to_string(), storage_dir })
}

/// Renames (or repairs a corrupted name on) a panel folder in `Base Panels`, `Master Panels`, or `Popup Windows`.
/// `folder_path` uses `\` or `/` separators (for popups, prefix with the popup window name, e.g. `Window\Modo`
/// or `Window\Folder0`); each segment matches either the decoded folder name or its CFB storage name (`Folder0`).
pub fn rename_folder(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    folder_path: &str,
    new_name: &str,
) -> Result<CreatedFolder, String> {
    let new_name = check_screen_identifier(new_name)?;
    let g = match group {
        Some(raw) => norm_group(raw).ok_or_else(|| format!("invalid group «{raw}» (base, master, or popup)"))?,
        None => BASE,
    };
    let segs: Vec<&str> = folder_path.trim().split(['\\', '/']).map(str::trim).filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        return Err("folder path is empty".into());
    }
    let comp = target_component_dir(cfb, target_index)?;

    let (mut cur_dir, folder_segs, prefix_parts): (String, &[&str], Vec<String>) = match g {
        BASE => (format!("{comp}/WindowList/BasePanelsList"), &segs[..], Vec::new()),
        MASTER => (format!("{comp}/WindowList/MasterPanelsNodeStorage"), &segs[..], Vec::new()),
        POPUP => {
            if segs.len() < 2 {
                return Err("for popup folders, specify `Window\\Folder`".into());
            }
            let popups_dir = format!("{comp}/PopupWindowList");
            let pw_raw = crate::swx::stream(cfb, &format!("{popups_dir}/PopupWindows")).ok_or("target has no popup windows")?;
            let (_, wins, _) = parse_popup_list(&pw_raw)?;
            let mut matched = None;
            for w in wins {
                let wdir = format!("{popups_dir}/{w}");
                if let Some(props) = crate::swx::stream(cfb, &format!("{wdir}/PageListProperties")) {
                    let wname = strings_in(&props, 0).into_iter().next().unwrap_or_else(|| w.clone());
                    if wname.eq_ignore_ascii_case(segs[0]) || w.eq_ignore_ascii_case(segs[0]) {
                        matched = Some((wdir, wname));
                        break;
                    }
                }
            }
            let (wdir, wname) = matched.ok_or_else(|| format!("popup window «{}» not found", segs[0]))?;
            (wdir, &segs[1..], vec![wname])
        }
        _ => unreachable!(),
    };

    let mut parent_dir = cur_dir.clone();
    let mut resolved_parts = prefix_parts;
    for (idx, seg) in folder_segs.iter().enumerate() {
        let fl_path = format!("{cur_dir}/FolderList");
        let (folders, _) = match crate::swx::stream(cfb, &fl_path) {
            Some(raw) => parse_name_list(&raw)?,
            None => (Vec::new(), vec![0]),
        };
        let mut hit = None;
        for fstorage in &folders {
            let fdir = format!("{cur_dir}/{fstorage}");
            let fname = crate::swx::stream(cfb, &format!("{fdir}/WindowEditorProperties"))
                .and_then(|wep| bstr_at(&wep, 58).map(|(s, _)| s));
            if fname.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(seg)) || fstorage.eq_ignore_ascii_case(seg) {
                hit = Some((fdir, fname.unwrap_or_else(|| fstorage.clone())));
                break;
            }
        }
        let Some((fdir, fname)) = hit else {
            return Err(format!("panel folder «{seg}» does not exist in «{folder_path}»"));
        };
        if idx + 1 == folder_segs.len() {
            parent_dir = cur_dir.clone();
        } else {
            resolved_parts.push(fname);
        }
        cur_dir = fdir;
    }

    // Refuse duplicate sibling folder names.
    if let Some(fl_raw) = crate::swx::stream(cfb, &format!("{parent_dir}/FolderList")) {
        if let Ok((siblings, _)) = parse_name_list(&fl_raw) {
            for sib in siblings {
                let sdir = format!("{parent_dir}/{sib}");
                if sdir == cur_dir {
                    continue;
                }
                if let Some(wep) = crate::swx::stream(cfb, &format!("{sdir}/WindowEditorProperties")) {
                    if let Some((sname, _)) = bstr_at(&wep, 58) {
                        if sname.eq_ignore_ascii_case(new_name) {
                            return Err(format!("a sibling folder named «{new_name}» already exists"));
                        }
                    }
                }
            }
        }
    }

    let wep_path = format!("{cur_dir}/WindowEditorProperties");
    let raw_wep = crate::swx::stream(cfb, &wep_path).ok_or_else(|| format!("missing {wep_path}"))?;
    let (updated_wep, name_id) = rewrite_folder_wep(&raw_wep, new_name)?;
    let mut ns = load_ns(cfb)?;
    if !ns.rename_entry(name_id, new_name) {
        return Err(format!("NameServer does not contain entry {name_id} for folder «{folder_path}»"));
    }
    crate::swx::write_stream(cfb, &wep_path, &updated_wep).map_err(|e| e.to_string())?;
    save_ns(cfb, &ns)?;

    resolved_parts.push(new_name.to_owned());
    Ok(CreatedFolder { path: resolved_parts.join("\\"), name: new_name.to_owned(), storage_dir: cur_dir })
}

/// Clones an existing base panel (`source_panel`) under a new name (`new_name`) with a free `PanelID` in `Base Panels`
/// (or inside `dest_folder`, creating it if missing). When `empty = true`, creates an empty panel using the source
/// panel's header (same target/version GUID, no `GraphicalObject`, and empty `StatusFlags`).
pub fn clone_panel(
    cfb: &mut Cfb,
    target_index: usize,
    source_panel: &str,
    new_name: &str,
    dest_folder: Option<&str>,
    empty: bool,
) -> Result<CreatedScreen, String> {
    clone_panel_with_id(cfb, target_index, source_panel, new_name, dest_folder, empty, None)
}

/// Like [`clone_panel`], but allows specifying `PanelID` explicitly (verifying it is not already in use in `Base Panels`).
pub fn clone_panel_with_id(
    cfb: &mut Cfb,
    target_index: usize,
    source_panel: &str,
    new_name: &str,
    dest_folder: Option<&str>,
    empty: bool,
    panel_id: Option<u32>,
) -> Result<CreatedScreen, String> {
    let new_name = check_screen_identifier(new_name)?;
    let all = list_screens(cfb, target_index, false);
    if all.iter().any(|s| s.group == BASE && s.name.eq_ignore_ascii_case(new_name)) {
        return Err(format!("a base panel named «{new_name}» already exists"));
    }
    let src = find_screen(&all, Some(BASE), source_panel)?.clone();
    let comp = target_component_dir(cfb, target_index)?;
    let (dest_dir, is_folder) = match dest_folder.map(str::trim).filter(|s| !s.is_empty()) {
        Some(f) => resolve_or_create_folder(cfb, &comp, f, true)?,
        None => (format!("{comp}/WindowList/BasePanelsList"), false),
    };

    // Free PanelID in Base Panels (or the requested one if unused).
    let new_panel_id = match panel_id {
        Some(id) => {
            if all.iter().any(|s| s.group == BASE && s.id == id) {
                return Err(format!("a base panel with PanelID {id} already exists"));
            }
            id
        }
        None => all.iter().filter(|s| s.group == BASE).map(|s| s.id).max().unwrap_or(0) + 1,
    };

    let (new_panel_dir, _) = clone_panel_into_dir(cfb, target_index, &src.dir, &dest_dir, is_folder, new_name, new_panel_id, empty)?;

    let out_path = match dest_folder.map(str::trim).filter(|s| !s.is_empty()) {
        Some(f) => format!("{}\\{new_name}", f.replace('/', "\\").trim_matches('\\')),
        None => new_name.to_owned(),
    };
    Ok(CreatedScreen { group: BASE.to_owned(), path: out_path, name: new_name.to_owned(), id: new_panel_id, storage_dir: new_panel_dir })
}

/// Clones an existing master panel (`source_master`) under a new name (`new_name`) with a free `PanelID`
/// (or explicit `panel_id`) in `Master Panels`.
pub fn clone_master_panel(
    cfb: &mut Cfb,
    target_index: usize,
    source_master: &str,
    new_name: &str,
    panel_id: Option<u32>,
) -> Result<CreatedScreen, String> {
    let new_name = check_screen_identifier(new_name)?;
    let all = list_screens(cfb, target_index, false);
    if all.iter().any(|s| s.group == MASTER && s.name.eq_ignore_ascii_case(new_name)) {
        return Err(format!("a master panel named «{new_name}» already exists"));
    }
    let src = find_screen(&all, Some(MASTER), source_master)?.clone();
    let comp = target_component_dir(cfb, target_index)?;
    let dest_dir = format!("{comp}/WindowList/MasterPanelsNodeStorage");

    let new_panel_id = match panel_id {
        Some(id) => {
            if all.iter().any(|s| s.group == MASTER && s.id == id) {
                return Err(format!("a master panel with PanelID {id} already exists"));
            }
            id
        }
        None => all.iter().filter(|s| s.group == MASTER).map(|s| s.id).max().unwrap_or(1_000_000) + 1,
    };

    let (new_panel_dir, _) = clone_panel_into_dir(cfb, target_index, &src.dir, &dest_dir, false, new_name, new_panel_id, false)?;
    Ok(CreatedScreen {
        group: MASTER.to_owned(),
        path: new_name.to_owned(),
        name: new_name.to_owned(),
        id: new_panel_id,
        storage_dir: new_panel_dir,
    })
}

/// Clones a panel inside an existing popup window (`window_name`) under a new name (`new_name`)
/// with a free `PanelID` (or explicit `panel_id`).
pub fn clone_popup_panel(
    cfb: &mut Cfb,
    target_index: usize,
    window_name: &str,
    source_panel: &str,
    new_name: &str,
    panel_id: Option<u32>,
) -> Result<CreatedScreen, String> {
    let new_name = check_screen_identifier(new_name)?;
    let all = list_screens(cfb, target_index, false);
    let src_query = if source_panel.contains('\\') {
        source_panel.to_owned()
    } else {
        format!("{window_name}\\{source_panel}")
    };
    let src = match find_screen(&all, Some(POPUP), &src_query) {
        Ok(s) => s.clone(),
        Err(err) if !source_panel.contains('\\') => {
            let matches: Vec<&ScreenFile> = all
                .iter()
                .filter(|s| {
                    s.group == POPUP
                        && s.window.as_ref().is_some_and(|(w, _)| w.eq_ignore_ascii_case(window_name))
                        && s.name.eq_ignore_ascii_case(source_panel.trim())
                })
                .collect();
            if matches.len() == 1 {
                matches[0].clone()
            } else {
                return Err(err);
            }
        }
        Err(err) => return Err(err),
    };
    let (win_name, _) = src.window.clone().ok_or("source panel does not belong to a popup window")?;
    if all.iter().any(|s| {
        s.group == POPUP
            && s.window.as_ref().is_some_and(|(w, _)| w.eq_ignore_ascii_case(&win_name))
            && s.name.eq_ignore_ascii_case(new_name)
    }) {
        return Err(format!("popup panel «{win_name}\\{new_name}» already exists"));
    }
    let dest_dir = src.dir.rsplit_once('/').map(|(p, _)| p.to_owned()).ok_or("invalid popup path")?;
    let is_folder = !src.folders.is_empty();

    let new_panel_id = match panel_id {
        Some(id) => {
            if all.iter().any(|s| s.group == POPUP && s.id == id) {
                return Err(format!("a popup panel with PanelID {id} already exists"));
            }
            id
        }
        None => all.iter().filter(|s| s.group == POPUP).map(|s| s.id).max().unwrap_or(10_000) + 1,
    };

    let (new_panel_dir, _) = clone_panel_into_dir(cfb, target_index, &src.dir, &dest_dir, is_folder, new_name, new_panel_id, false)?;
    let mut path_parts = src.folders.clone();
    path_parts.push(win_name);
    path_parts.push(new_name.to_owned());
    Ok(CreatedScreen {
        group: POPUP.to_owned(),
        path: path_parts.join("\\"),
        name: new_name.to_owned(),
        id: new_panel_id,
        storage_dir: new_panel_dir,
    })
}

/// Shared panel-cloning core (`BasePanelsList`, `FolderN`, `MasterPanelsNodeStorage`, or
/// `PopupWindowList/UniqueNameK`): allocates a `PanelN` storage, updates `WindowList`,
/// `WindowEditorProperties`, and `NameServer`, copies streams while rewriting `WindowObject`,
/// and duplicates all on-disk `LangManagerData` text/font entries referenced by `GraphicalObject`
/// so the cloned panel never shares `string_id`s with the source panel.
#[allow(clippy::too_many_arguments)]
fn clone_panel_into_dir(
    cfb: &mut Cfb,
    target_index: usize,
    src_dir: &str,
    dest_dir: &str,
    is_folder: bool,
    new_name: &str,
    new_panel_id: u32,
    empty: bool,
) -> Result<(String, u32), String> {
    let is_folder = is_folder || dest_dir.rsplit('/').next().is_some_and(|s| s.starts_with("Folder"));
    let wep_path = format!("{dest_dir}/WindowEditorProperties");
    let mut wep = crate::swx::stream(cfb, &wep_path).ok_or_else(|| format!("missing {wep_path}"))?;
    let dest_ns_group = u32_at(&wep, 0).ok_or("WindowEditorProperties missing NameServer group")?;
    let counter_at = wep_panel_counter_offset(&wep, is_folder)?;
    let wl_path = format!("{dest_dir}/WindowList");
    let (mut wl_items, wl_tail) = match crate::swx::stream(cfb, &wl_path) {
        Some(raw) => parse_name_list(&raw)?,
        None => (Vec::new(), vec![0]),
    };
    let mut storage_num = u32_at(&wep, counter_at).unwrap_or(0);
    while wl_items.iter().any(|x| x == &format!("Panel{storage_num}")) {
        storage_num += 1;
    }
    let new_storage = format!("Panel{storage_num}");
    put_u32(&mut wep, counter_at, storage_num + 1);
    let new_panel_dir = format!("{dest_dir}/{new_storage}");

    let mut ns = load_ns(cfb)?;
    let new_name_id = ns.add_entry(dest_ns_group, new_name)?;

    let src_wo = crate::swx::stream(cfb, &format!("{src_dir}/WindowObject")).ok_or("missing WindowObject on source panel")?;
    let new_wo = rewrite_window_object(&src_wo, new_name_id, new_name, new_panel_id)?;

    let src_streams = if empty {
        Vec::new()
    } else {
        crate::vdz::streams_under(cfb, src_dir)
    };

    // Clone all LangTable string_ids referenced by GraphicalObject BEFORE mutating the CFB so
    // the new panel gets independent LangManagerData entries and any failure leaves CFB clean.
    let src_prefix = format!("{src_dir}/");
    let mut cloned_go: Option<Vec<u8>> = None;
    let mut updated_lang: Option<(String, Vec<u8>)> = None;
    if !empty {
        if let Some((_, go_bytes)) = src_streams
            .iter()
            .find(|(p, _)| p.strip_prefix(&src_prefix) == Some("GraphicalObject"))
        {
            if !go_bytes.is_empty() {
                let mut po = PanelObjects::parse(go_bytes)?;
                if crate::panel_ops::panel_has_lang_string_ids(&po) {
                    let (lang_path, lang_res) = crate::langdb::load(cfb, target_index)
                        .ok_or("target is missing LangManager/LangManagerData")?;
                    let mut lang = lang_res?;
                    let cloned_count = lang.batch(|lt| crate::panel_ops::clone_panel_lang_strings(&mut po, lt))?;
                    if cloned_count > 0 {
                        let new_go = po.stream();
                        PanelObjects::parse(&new_go)
                            .map_err(|e| format!("internal verification failed after cloning GraphicalObject: {e}"))?;
                        cloned_go = Some(new_go);
                        updated_lang = Some((lang_path, lang.b));
                    }
                }
            }
        }
    }

    cfb.create_storage(&new_panel_dir).map_err(|e| format!("failed to create {new_panel_dir}: {e}"))?;
    if empty {
        let ver = crate::swx::stream(cfb, &format!("{src_dir}/Version")).unwrap_or_else(|| 14u32.to_le_bytes().to_vec());
        let tab = crate::swx::stream(cfb, &format!("{src_dir}/TabGroup")).unwrap_or_else(|| vec![1, 0, 0, 0, 0, 0, 0]);
        let empty_sf: [u8; 13] = [6, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0];
        crate::swx::write_stream(cfb, &format!("{new_panel_dir}/Version"), &ver).map_err(|e| e.to_string())?;
        crate::swx::write_stream(cfb, &format!("{new_panel_dir}/TabGroup"), &tab).map_err(|e| e.to_string())?;
        crate::swx::write_stream(cfb, &format!("{new_panel_dir}/StatusFlags"), &empty_sf).map_err(|e| e.to_string())?;
        crate::swx::write_stream(cfb, &format!("{new_panel_dir}/WindowObject"), &new_wo).map_err(|e| e.to_string())?;
    } else {
        for (p, data) in src_streams {
            let Some(rel) = p.strip_prefix(&src_prefix) else { continue };
            let target_p = format!("{new_panel_dir}/{rel}");
            if let Some((parent, _)) = target_p.rsplit_once('/') {
                if parent != new_panel_dir && !cfb.exists(parent) {
                    cfb.create_storage_all(parent).map_err(|e| format!("failed to create {parent}: {e}"))?;
                }
            }
            let payload = if rel == "WindowObject" {
                new_wo.as_slice()
            } else if rel == "GraphicalObject" {
                cloned_go.as_deref().unwrap_or(data.as_slice())
            } else {
                data.as_slice()
            };
            crate::swx::write_stream(cfb, &target_p, payload).map_err(|e| e.to_string())?;
        }
    }

    if let Some((lang_path, lang_bytes)) = updated_lang {
        crate::swx::write_stream(cfb, &lang_path, &lang_bytes).map_err(|e| e.to_string())?;
    }
    wl_items.push(new_storage);
    crate::swx::write_stream(cfb, &wl_path, &encode_name_list(&wl_items, &wl_tail)).map_err(|e| e.to_string())?;
    crate::swx::write_stream(cfb, &wep_path, &wep).map_err(|e| e.to_string())?;
    save_ns(cfb, &ns)?;
    Ok((new_panel_dir, new_name_id))
}

/// Node in `MasterPanelManagerStream` (5-byte base panel or 16-byte master panel).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MasterPanelNode {
    Base(u32),
    Master { id: u32, tail: [u8; 12] },
}

/// Master-panel → base-panel link in `MasterPanelManagerStream` (13 bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasterPanelLink {
    pub master_id: u32,
    pub base_id: u32,
    pub tail: [u8; 5],
}

/// `MasterPanelManagerStorage/MasterPanelManagerStream`: registry of base/master panels and
/// `master_id → base_id` links determining which master panel each base panel inherits from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasterPanelManager {
    pub version: u8,
    pub nodes: Vec<MasterPanelNode>,
    pub links: Vec<MasterPanelLink>,
    pub trailer: Vec<u8>,
}

impl MasterPanelManager {
    pub fn parse(b: &[u8]) -> Result<Self, String> {
        if b.len() < 9 {
            return Err("MasterPanelManagerStream too short".into());
        }
        let version = b[0];
        let node_count = u32_at(b, 1).ok_or("MasterPanelManagerStream missing node count")? as usize;
        let mut p = 5;
        let mut nodes = Vec::with_capacity(node_count);
        for _ in 0..node_count {
            let id = u32_at(b, p).ok_or("truncated MasterPanelManagerStream node")?;
            let is_master = *b.get(p + 4).ok_or("truncated MasterPanelManagerStream node flag")?;
            if is_master == 0 {
                nodes.push(MasterPanelNode::Base(id));
                p += 5;
            } else {
                let tail: [u8; 12] = b
                    .get(p + 4..p + 16)
                    .ok_or("truncated MasterPanelManagerStream master node")?
                    .try_into()
                    .unwrap();
                nodes.push(MasterPanelNode::Master { id, tail });
                p += 16;
            }
        }
        let link_count = u32_at(b, p).ok_or("MasterPanelManagerStream missing link count")? as usize;
        p += 4;
        let mut links = Vec::with_capacity(link_count);
        for _ in 0..link_count {
            let master_id = u32_at(b, p).ok_or("truncated MasterPanelManagerStream link")?;
            let base_id = u32_at(b, p + 4).ok_or("truncated MasterPanelManagerStream link")?;
            let tail: [u8; 5] = b
                .get(p + 8..p + 13)
                .ok_or("truncated MasterPanelManagerStream link tail")?
                .try_into()
                .unwrap();
            links.push(MasterPanelLink { master_id, base_id, tail });
            p += 13;
        }
        Ok(Self { version, nodes, links, trailer: b[p..].to_vec() })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + self.nodes.len() * 16 + self.links.len() * 13 + self.trailer.len());
        out.push(self.version);
        out.extend_from_slice(&(self.nodes.len() as u32).to_le_bytes());
        for n in &self.nodes {
            match n {
                MasterPanelNode::Base(id) => {
                    out.extend_from_slice(&id.to_le_bytes());
                    out.push(0);
                }
                MasterPanelNode::Master { id, tail } => {
                    out.extend_from_slice(&id.to_le_bytes());
                    out.extend_from_slice(tail);
                }
            }
        }
        out.extend_from_slice(&(self.links.len() as u32).to_le_bytes());
        for l in &self.links {
            out.extend_from_slice(&l.master_id.to_le_bytes());
            out.extend_from_slice(&l.base_id.to_le_bytes());
            out.extend_from_slice(&l.tail);
        }
        out.extend_from_slice(&self.trailer);
        out
    }

    pub fn load(cfb: &mut Cfb, target_index: usize) -> Result<(String, Self), String> {
        let comp = target_component_dir(cfb, target_index)?;
        let path = format!("{comp}/MasterPanelManagerStorage/MasterPanelManagerStream");
        let raw = crate::swx::stream(cfb, &path).ok_or_else(|| format!("missing {path}"))?;
        Ok((path, Self::parse(&raw)?))
    }

    pub fn save(&self, cfb: &mut Cfb, path: &str) -> Result<(), String> {
        crate::swx::write_stream(cfb, path, &self.encode()).map_err(|e| e.to_string())
    }

    pub fn add_base_panel(&mut self, panel_id: u32) {
        if !self.nodes.iter().any(|n| matches!(n, MasterPanelNode::Base(id) if *id == panel_id)) {
            self.nodes.push(MasterPanelNode::Base(panel_id));
        }
    }

    pub fn add_master_panel(&mut self, master_id: u32) {
        if !self.nodes.iter().any(|n| matches!(n, MasterPanelNode::Master { id, .. } if *id == master_id)) {
            let default_tail = self
                .nodes
                .iter()
                .find_map(|n| match n {
                    MasterPanelNode::Master { tail, .. } => Some(*tail),
                    _ => None,
                })
                .unwrap_or([1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
            self.nodes.push(MasterPanelNode::Master { id: master_id, tail: default_tail });
        }
    }

    pub fn link(&mut self, master_id: u32, base_id: u32) {
        self.add_master_panel(master_id);
        self.add_base_panel(base_id);
        if let Some(existing) = self.links.iter_mut().find(|l| l.base_id == base_id) {
            existing.master_id = master_id;
        } else {
            self.links.push(MasterPanelLink { master_id, base_id, tail: [0; 5] });
        }
    }

    pub fn master_of(&self, base_id: u32) -> Option<u32> {
        self.links.iter().find(|l| l.base_id == base_id).map(|l| l.master_id)
    }
}

/// Builds `PopupWindowList/UniqueNameK/WindowEditorProperties` (79 bytes, verified against `McpCarpetas.vdz`).
fn build_popup_wep(ns_group: u32, target_ns_group: u32, next_panel_counter: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(79);
    out.extend_from_slice(&ns_group.to_le_bytes()); // +0
    out.extend_from_slice(&target_ns_group.to_le_bytes()); // +4
    out.extend_from_slice(&1u32.to_le_bytes()); // +8
    out.extend_from_slice(&10u32.to_le_bytes()); // +12
    out.extend_from_slice(&10u32.to_le_bytes()); // +16
    out.extend_from_slice(&20u32.to_le_bytes()); // +20
    out.extend_from_slice(&20u32.to_le_bytes()); // +24
    out.extend_from_slice(&1u32.to_le_bytes()); // +28
    out.extend_from_slice(&0u32.to_le_bytes()); // +32
    out.extend_from_slice(&1u32.to_le_bytes()); // +36
    out.extend_from_slice(&0u32.to_le_bytes()); // +40
    out.extend_from_slice(&1u32.to_le_bytes()); // +44
    out.extend_from_slice(&1u32.to_le_bytes()); // +48
    out.extend_from_slice(&0u32.to_le_bytes()); // +52
    out.extend_from_slice(&2u16.to_le_bytes()); // +56
    out.extend_from_slice(&[0u8; 8]); // +58..66
    out.extend_from_slice(&next_panel_counter.to_le_bytes()); // +66 (0x42)
    out.extend_from_slice(&[0u8; 9]); // +70..79
    out
}

/// Builds `PopupWindowList/UniqueNameK/PageListProperties` (version 6, verified against `McpCarpetas.vdz`).
fn build_page_list_props(name_id: u32, window_id: u32, name: &str, width: u32, height: u32) -> Vec<u8> {
    let enc = bstr_bytes(name);
    let len_bytes = u32_at(&enc, 0).unwrap();
    let mut out = Vec::with_capacity(55 + enc.len());
    out.extend_from_slice(&6u32.to_le_bytes()); // +0: version 6
    out.extend_from_slice(&name_id.to_le_bytes()); // +4: NameServer entry id
    out.extend_from_slice(&window_id.to_le_bytes()); // +8: WindowID
    out.extend_from_slice(&2u32.to_le_bytes()); // +12
    out.extend_from_slice(&[0u8; 10]); // +16..26
    out.extend_from_slice(&width.to_le_bytes()); // +26: WindowWidth
    out.extend_from_slice(&height.to_le_bytes()); // +30: WindowHeight
    out.extend_from_slice(&1u32.to_le_bytes()); // +34
    out.extend_from_slice(&[0u8; 8]); // +38..46
    out.extend_from_slice(&4u32.to_le_bytes()); // +46
    out.extend_from_slice(&len_bytes.to_le_bytes()); // +50: len1
    out.extend_from_slice(&enc); // +54: len2 + UTF-16LE + NUL
    out.push(0); // trailing byte
    out
}

/// Creates an empty base panel named `name` in `Base Panels` (or inside `folder`, creating it if missing), without opening Vijeo.
pub fn create_panel(cfb: &mut Cfb, target_index: usize, name: &str, folder: Option<&str>) -> Result<CreatedScreen, String> {
    let all = list_screens(cfb, target_index, false);
    let template = all.iter().find(|s| s.group == BASE).ok_or("target has no base panel to use as template")?;
    let template_path = template.path();
    clone_panel(cfb, target_index, &template_path, name, folder, true)
}

/// Creates a new popup window named `name` with an empty inner `Panel1` (`PanelID >= 10001`, `WindowID >= 1`)
/// directly in `.SwxCF`, without opening Vijeo.
pub fn create_popup_window(cfb: &mut Cfb, target_index: usize, name: &str) -> Result<CreatedScreen, String> {
    let name = check_screen_identifier(name)?;
    let all = list_screens(cfb, target_index, false);
    if all
        .iter()
        .any(|s| s.group == POPUP && s.window.as_ref().is_some_and(|(w, _)| w.eq_ignore_ascii_case(name)))
    {
        return Err(format!("a popup window named «{name}» already exists"));
    }

    let comp = target_component_dir(cfb, target_index)?;
    let popups_dir = format!("{comp}/PopupWindowList");
    let pwp_path = format!("{popups_dir}/PopupWindowsProperties");
    let pw_path = format!("{popups_dir}/PopupWindows");

    let mut pwp = crate::swx::stream(cfb, &pwp_path)
        .ok_or_else(|| format!("target is missing {pwp_path}"))?;
    if pwp.len() < 29 {
        return Err("PopupWindowsProperties too short".into());
    }
    let popup_windows_ns_group = u32_at(&pwp, 0).ok_or("PopupWindowsProperties missing NameServer group")?;
    let target_ns_group = u32_at(&pwp, 4).ok_or("PopupWindowsProperties missing target NameServer group")?;

    let (pw_prefix, mut pw_items, pw_tail) = match crate::swx::stream(cfb, &pw_path) {
        Some(raw) => parse_popup_list(&raw)?,
        None => (1u8, Vec::new(), vec![0u8; 5]),
    };

    // Reuse WindowObject template from an existing popup panel if available, else a base panel.
    let template = all
        .iter()
        .find(|s| s.group == POPUP)
        .or_else(|| all.iter().find(|s| s.group == BASE))
        .ok_or("target has no existing panel to use as WindowObject template")?;
    let template_wo = crate::swx::stream(cfb, &format!("{}/WindowObject", template.dir))
        .ok_or("template panel is missing WindowObject")?;
    let template_ver = crate::swx::stream(cfb, &format!("{}/Version", template.dir))
        .unwrap_or_else(|| 14u32.to_le_bytes().to_vec());
    let template_tab = crate::swx::stream(cfb, &format!("{}/TabGroup", template.dir))
        .unwrap_or_else(|| vec![1, 0, 0, 0, 0, 0, 0]);

    // Default popup dimensions: inherit from an existing popup if present, else 120x60 (safe on all HMI resolutions).
    let (width, height) = all
        .iter()
        .find(|s| s.group == POPUP)
        .and_then(|s| s.dir.rsplit_once('/').map(|(wdir, _)| wdir))
        .and_then(|wdir| crate::swx::stream(cfb, &format!("{wdir}/PageListProperties")))
        .and_then(|raw| Some((u32_at(&raw, 26)?, u32_at(&raw, 30)?)))
        .filter(|&(w, h)| w >= 32 && h >= 32)
        .unwrap_or((120, 60));

    let mut storage_num = u32_at(&pwp, 25).unwrap_or(0);
    while pw_items.iter().any(|x| x == &format!("UniqueName{storage_num}")) {
        storage_num += 1;
    }
    let unique_name = format!("UniqueName{storage_num}");
    put_u32(&mut pwp, 25, storage_num + 1);

    let new_window_id = all
        .iter()
        .filter(|s| s.group == POPUP)
        .filter_map(|s| s.window.as_ref().map(|(_, wid)| *wid))
        .max()
        .unwrap_or(0)
        + 1;
    let new_panel_id = all
        .iter()
        .filter(|s| s.group == POPUP)
        .map(|s| s.id)
        .max()
        .unwrap_or(10_000)
        + 1;

    let inner_panel_name = "Panel1";
    let mut ns = load_ns(cfb)?;
    let window_name_id = ns.add_entry(popup_windows_ns_group, name)?;
    let (panel_ns_group, panel_name_id) = ns.add_panel_group(target_ns_group, inner_panel_name)?;

    let page_props = build_page_list_props(window_name_id, new_window_id, name, width, height);
    parse_page_list_props(&page_props).ok_or("internal error: generated PageListProperties failed round-trip")?;
    let mut new_wo = rewrite_window_object(&template_wo, panel_name_id, inner_panel_name, new_panel_id)?;
    // Reset next_object_id (+68 in tail) to 0 for an empty panel.
    if let Some((_, _, _, after_id)) = parse_window_object(&new_wo) {
        if after_id + 72 <= new_wo.len() {
            put_u32(&mut new_wo, after_id + 68, 0);
        }
    }
    let popup_wep = build_popup_wep(panel_ns_group, target_ns_group, 1);

    let wdir = format!("{popups_dir}/{unique_name}");
    let pdir = format!("{wdir}/Panel0");
    cfb.create_storage_all(&pdir)
        .map_err(|e| format!("failed to create {pdir}: {e}"))?;

    let empty_sf: [u8; 13] = [6, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0];
    crate::swx::write_stream(cfb, &format!("{wdir}/Version"), &12u32.to_le_bytes()).map_err(|e| e.to_string())?;
    crate::swx::write_stream(cfb, &format!("{wdir}/PageListProperties"), &page_props).map_err(|e| e.to_string())?;
    crate::swx::write_stream(cfb, &format!("{wdir}/WindowEditorProperties"), &popup_wep).map_err(|e| e.to_string())?;
    crate::swx::write_stream(cfb, &format!("{wdir}/WindowList"), &encode_name_list(&["Panel0".into()], &[0])).map_err(|e| e.to_string())?;
    crate::swx::write_stream(cfb, &format!("{wdir}/FolderList"), &encode_name_list(&[], &[0])).map_err(|e| e.to_string())?;

    crate::swx::write_stream(cfb, &format!("{pdir}/Version"), &template_ver).map_err(|e| e.to_string())?;
    crate::swx::write_stream(cfb, &format!("{pdir}/TabGroup"), &template_tab).map_err(|e| e.to_string())?;
    crate::swx::write_stream(cfb, &format!("{pdir}/StatusFlags"), &empty_sf).map_err(|e| e.to_string())?;
    crate::swx::write_stream(cfb, &format!("{pdir}/WindowObject"), &new_wo).map_err(|e| e.to_string())?;

    pw_items.push(unique_name);
    crate::swx::write_stream(cfb, &pw_path, &encode_popup_list(pw_prefix, &pw_items, &pw_tail)).map_err(|e| e.to_string())?;
    crate::swx::write_stream(cfb, &pwp_path, &pwp).map_err(|e| e.to_string())?;
    save_ns(cfb, &ns)?;

    Ok(CreatedScreen {
        group: POPUP.to_owned(),
        path: format!("{name}\\{inner_panel_name}"),
        name: name.to_owned(),
        id: new_panel_id,
        storage_dir: pdir,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLES: &str = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples";
    const CORPUS: &str = concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus\xml");

    fn streams_of(p: &std::path::Path) -> BTreeMap<String, Vec<u8>> {
        let mut c = crate::swx::open_vdz(p).unwrap();
        crate::swx::all_streams(&mut c).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect()
    }

    /// The screens of all four examples match the Vijeo-exported XML: group, path, name, and id.
    #[test]
    fn matches_the_exported_xml() {
        for (name, xml) in [
            ("Compact_Modbus SL_M221_Book", "Compact_Modbus SL_M221 Book"),
            ("Compact_Hardwired_M221", "Compact_Hardwired_M221"),
            ("MaterialWork_Drill_HW_M221", "Material Working_Drill machine_H"),
            ("Packaging_TempCtrl_HW_M221", "Packaging_TempCtrl_HW_M221"),
        ] {
            let vdz = std::path::Path::new(EXAMPLES).join(format!("{name}.vdz"));
            let Ok(text) = std::fs::read(std::path::Path::new(CORPUS).join(format!("{xml}.vxml"))) else { return };
            if !vdz.is_file() {
                return;
            }
            let text = crate::reports::decode_text(&text);
            let doc = crate::vxml::parse(&text).unwrap();
            let mut expected: Vec<(String, String, String, String, String)> = crate::vxml::targets(&doc)
                .into_iter()
                .flat_map(crate::vxml::panel_ids)
                .map(|p| (p.group, p.path, p.name, p.id, p.window))
                .collect();
            let mut got: Vec<(String, String, String, String, String)> = screens(&streams_of(&vdz))
                .into_iter()
                .map(|s| (s.group.to_owned(), s.path(), s.name.clone(), format!("P{}", s.id), s.window.map(|w| w.0).unwrap_or_default()))
                .collect();
            expected.sort();
            got.sort();
            assert_eq!(got, expected, "{name}");
            assert!(got.len() > 5);
        }
    }

    /// Folders (including a nested folder) created with Vijeo in a copy of the Modbus example (`live_probe_panel_folders`).
    #[test]
    fn reads_panel_folders() {
        let p = std::path::Path::new(CORPUS).join("../McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let all = screens(&streams_of(&p));
        let inside: Vec<&ScreenFile> = all.iter().filter(|s| !s.folders.is_empty()).collect();
        assert_eq!(inside.len(), 1, "{all:#?}");
        assert_eq!((inside[0].path(), inside[0].label()), ("Folder1\\Panel5".to_owned(), "Folder «Folder1» › Panel «Panel5»".to_owned()));
        assert_eq!(all.iter().filter(|s| s.group == BASE).count(), 16);
    }

    #[test]
    fn reads_panel_objects_offline_across_base_popup_and_master_with_lang_texts() {
        let p = std::path::Path::new(CORPUS).join("../McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();

        // 1. Base panel (Start): reads objects and resolves texts from LangManagerData.
        let start = read_panel_objects(&mut cfb, 0, Some("base"), "Start").unwrap();
        assert_eq!(start.screen.name, "Start");
        assert!(start.count > 5, "expected objects in Start: {}", start.count);
        let all_texts: Vec<String> = start
            .objects
            .iter()
            .flat_map(|o| o.strings.iter().chain(o.children.iter().flat_map(|c| c.strings.iter())))
            .cloned()
            .collect();
        assert!(!all_texts.is_empty(), "expected resolved texts from LangManagerData in Start");

        // 2. Panel with SmartObjects (DateAndTime): detects SmartObject and its variables.
        let dt = read_panel_objects(&mut cfb, 0, Some("base"), "DateAndTime").unwrap();
        let smarts: Vec<&PanelObject> = dt.objects.iter().filter(|o| o.kind == "SmartObject").collect();
        assert!(!smarts.is_empty(), "expected smart objects in DateAndTime: {:#?}", dt.objects);
        assert!(smarts.iter().any(|s| s.smart_object.is_some()), "missing smart_object id");

        // 3. Popup window (ComErrorCodes): offline reading (unavailable with online panel_objects).
        let pop = read_panel_objects(&mut cfb, 0, Some("popup"), "ComErrorCodes").unwrap();
        assert_eq!(pop.screen.group, POPUP);
        assert!(pop.count > 0, "expected objects in popup ComErrorCodes");

        // 4. Master panel (Standard): offline reading.
        let master = read_panel_objects(&mut cfb, 0, Some("master"), "Standard").unwrap();
        assert_eq!(master.screen.group, MASTER);
        assert!(master.count > 0, "expected objects in master panel Standard");

        // 5. Empty panel (Folder1\Panel5): no GraphicalObject, returns empty list without error.
        let empty = read_panel_objects(&mut cfb, 0, Some("base"), "Folder1\\Panel5").unwrap();
        assert_eq!(empty.count, 0);
        assert!(empty.objects.is_empty());
    }

    #[test]
    fn offline_panel_lifecycle_roundtrip() {
        let p = std::path::Path::new(CORPUS).join("../McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();

        // Verify that NameServer round-trips byte-for-byte before editing.
        let ns_raw = crate::swx::stream(&mut cfb, "/Services/NameServer").unwrap();
        let ns_parsed = NsTree::parse(&ns_raw).unwrap();
        let ns_enc = ns_parsed.encode();
        assert_eq!(&ns_raw[..ns_enc.len()], ns_enc.as_slice());

        let before_count = list_screens(&mut cfb, 0, false).len();

        // 1. Create nested folder.
        let folder = create_folder(&mut cfb, 0, "Plant\\Motors").unwrap();
        assert_eq!(folder.path, "Plant\\Motors");
        assert_eq!(folder.name, "Motors");

        // 2. Create empty panel inside the folder.
        let created = create_panel(&mut cfb, 0, "MotorAux", Some("Plant\\Motors")).unwrap();
        assert_eq!(created.path, "Plant\\Motors\\MotorAux");
        assert!(created.id > 5);
        assert_eq!(list_screens(&mut cfb, 0, false).len(), before_count + 1);
        let read_new = read_panel_objects(&mut cfb, 0, Some("base"), "Plant\\Motors\\MotorAux").unwrap();
        assert_eq!(read_new.count, 0);

        // 3. Clone existing panel (Energy) with its objects.
        let orig_energy = read_panel_objects(&mut cfb, 0, Some("base"), "Energy").unwrap();
        let cloned = clone_panel(&mut cfb, 0, "Energy", "EnergyCopy", None, false).unwrap();
        assert_eq!(cloned.name, "EnergyCopy");
        assert_eq!(cloned.id, created.id + 1);
        let cloned_objs = read_panel_objects(&mut cfb, 0, Some("base"), "EnergyCopy").unwrap();
        assert_eq!(cloned_objs.count, orig_energy.count);

        // 4. Rename base panel and popup window.
        let ren_base = rename_panel(&mut cfb, 0, Some("base"), "EnergyCopy", "EnergyBackup").unwrap();
        assert_eq!(ren_base.id, cloned.id);
        assert_eq!(ren_base.name, "EnergyBackup");
        assert!(find_screen(&list_screens(&mut cfb, 0, false), Some("base"), "EnergyBackup").is_ok());

        let ren_pop = rename_panel(&mut cfb, 0, Some("popup"), "ComErrorCodes", "ErroresCom").unwrap();
        assert_eq!(ren_pop.name, "ErroresCom");
        assert_eq!(ren_pop.id, 1);

        // 5. Detect button references (Start/Energy are targeted by ChangePanel buttons).
        let energy_id = orig_energy.screen.id;
        let refs = panel_id_references(&mut cfb, 0, &[energy_id]);
        assert!(!refs.is_empty(), "Energy should have ChangePanel buttons pointing to it");
        assert!(delete_panel(&mut cfb, 0, Some("base"), "Energy", false).is_err(), "must refuse without force");

        // 6. Delete created panels without references.
        let del1 = delete_panel(&mut cfb, 0, Some("base"), "EnergyBackup", false).unwrap();
        assert_eq!(del1.name, "EnergyBackup");
        assert!(del1.dangling_references.is_empty());
        let del2 = delete_panel(&mut cfb, 0, Some("base"), "Plant\\Motors\\MotorAux", false).unwrap();
        assert_eq!(del2.name, "MotorAux");

        // Reopen the entire CFB from bytes to verify structural integrity.
        let bytes = crate::swx::into_bytes(cfb).unwrap();
        let mut reopened = cfb::CompoundFile::open(std::io::Cursor::new(bytes)).unwrap();
        let final_screens = list_screens(&mut reopened, 0, true);
        assert_eq!(final_screens.len(), before_count);
        assert!(final_screens.iter().any(|s| s.group == POPUP && s.window.as_ref().is_some_and(|(w, _)| w == "ErroresCom")));
        // NameServer remains parseable by swx and tagdb.
        assert_eq!(crate::swx::target_names(&mut reopened).unwrap().len(), 1);
    }

    #[test]
    fn clones_master_and_popup_panels_and_roundtrips_master_manager() {
        let p = std::path::Path::new(CORPUS).join("../McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();

        // Round-trip MasterPanelManagerStream if present.
        if let Ok((mpm_path, mut mpm)) = MasterPanelManager::load(&mut cfb, 0) {
            let orig_raw = crate::swx::stream(&mut cfb, &mpm_path).unwrap();
            assert_eq!(mpm.encode(), orig_raw);

            let cloned_m = clone_master_panel(&mut cfb, 0, "Standard", "StandardCopy", None).unwrap();
            assert_eq!(cloned_m.group, MASTER);
            assert_eq!(cloned_m.name, "StandardCopy");
            mpm.add_master_panel(cloned_m.id);
            mpm.save(&mut cfb, &mpm_path).unwrap();
            let (_, mpm2) = MasterPanelManager::load(&mut cfb, 0).unwrap();
            assert!(mpm2.nodes.iter().any(|n| matches!(n, MasterPanelNode::Master { id, .. } if *id == cloned_m.id)));
        }

        // Clone panel inside popup ComErrorCodes.
        let pop_src = list_screens(&mut cfb, 0, false).into_iter().find(|s| s.group == POPUP).unwrap();
        let (win_name, _) = pop_src.window.clone().unwrap();
        let cloned_p = clone_popup_panel(&mut cfb, 0, &win_name, &pop_src.name, "PopupCopy", None).unwrap();
        assert_eq!(cloned_p.group, POPUP);
        assert_eq!(cloned_p.name, "PopupCopy");
        assert!(find_screen(&list_screens(&mut cfb, 0, false), Some("popup"), &format!("{win_name}\\PopupCopy")).is_ok());
    }

    #[test]
    fn cloned_panels_get_independent_langdb_entries_across_base_master_and_popup() {
        let p = std::path::Path::new(CORPUS).join("../McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();
        let before_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();

        let ids_of = |cfb: &mut Cfb, dir: &str| -> Vec<u32> {
            let go = crate::swx::stream(cfb, &format!("{dir}/GraphicalObject")).unwrap();
            let po = PanelObjects::parse(&go).unwrap();
            crate::panel_ops::collect_panel_string_ids(&po)
        };

        // 1. Base panel clone (Start -> Start_SET5) gets completely disjoint string_ids.
        let src_base = find_screen(&list_screens(&mut cfb, 0, false), Some("base"), "Start").unwrap().clone();
        let src_base_ids = ids_of(&mut cfb, &src_base.dir);
        assert!(!src_base_ids.is_empty(), "expected on-disk string_ids in Start");
        let (_, lang_before_res) = crate::langdb::load(&mut cfb, 0).unwrap();
        let lang_before = lang_before_res.unwrap();
        let orig_base_texts: Vec<(u32, String, Option<Vec<u8>>)> = src_base_ids
            .iter()
            .filter_map(|&id| lang_before.text(id).map(|t| (id, t.to_owned(), lang_before.font_of(id))))
            .collect();
        assert!(!orig_base_texts.is_empty());

        let cloned_base = clone_panel(&mut cfb, 0, "Start", "Start_SET5", None, false).unwrap();
        let cloned_base_ids = ids_of(&mut cfb, &cloned_base.storage_dir);
        assert_eq!(cloned_base_ids.len(), src_base_ids.len());
        assert!(
            cloned_base_ids.iter().all(|id| !src_base_ids.contains(id)),
            "cloned base panel must not share string_ids with source: src={src_base_ids:?} cloned={cloned_base_ids:?}"
        );

        // Cloned IDs have identical initial text and per-entry font as the source.
        let (_, lang_after_clone_res) = crate::langdb::load(&mut cfb, 0).unwrap();
        let lang_after_clone = lang_after_clone_res.unwrap();
        for (&src_id, &dst_id) in src_base_ids.iter().zip(&cloned_base_ids) {
            if lang_before.has(src_id) {
                assert_eq!(lang_after_clone.text(dst_id), lang_before.text(src_id));
                assert_eq!(lang_after_clone.font_of(dst_id), lang_before.font_of(src_id));
            }
        }

        // 2. Editing text on the cloned base panel does NOT mutate the original panel or its LangTable entries.
        let cloned_before_edit = read_panel_objects(&mut cfb, 0, Some("base"), "Start_SET5").unwrap();
        let (target_obj_path, sample_text) = cloned_before_edit
            .objects
            .iter()
            .find_map(|o| {
                if o.kind == "Text" {
                    o.strings.iter().find(|s| !s.trim().is_empty()).map(|s| (o.path.clone(), s.clone()))
                } else {
                    None
                }
            })
            .expect("expected a Text object with non-empty text in Start_SET5");
        let ops: Vec<vijeo_core::PanelEditOp> = serde_json::from_value(serde_json::json!([
            { "op": "set_text", "object": target_obj_path, "old": sample_text, "new": "SET5_REPLACED_LABEL" }
        ]))
        .unwrap();
        let edit_res = crate::panel_ops::edit_panel_offline(&mut cfb, 0, Some("base"), "Start_SET5", &ops, false).unwrap();
        assert!(edit_res.applied);

        let orig_read = read_panel_objects(&mut cfb, 0, Some("base"), "Start").unwrap();
        let orig_all_strings: Vec<String> = orig_read
            .objects
            .iter()
            .flat_map(|o| o.strings.iter().chain(o.children.iter().flat_map(|c| c.strings.iter())))
            .cloned()
            .collect();
        assert!(
            orig_all_strings.iter().any(|s| s.contains(&sample_text)),
            "original panel lost its text after editing clone: {orig_all_strings:?}"
        );
        assert!(
            !orig_all_strings.iter().any(|s| s.contains("SET5_REPLACED_LABEL")),
            "edit on clone leaked into original panel: {orig_all_strings:?}"
        );

        let cloned_read = read_panel_objects(&mut cfb, 0, Some("base"), "Start_SET5").unwrap();
        let cloned_all_strings: Vec<String> = cloned_read
            .objects
            .iter()
            .flat_map(|o| o.strings.iter().chain(o.children.iter().flat_map(|c| c.strings.iter())))
            .cloned()
            .collect();
        assert!(cloned_all_strings.iter().any(|s| s.contains("SET5_REPLACED_LABEL")));

        // 3. Master panel and Popup panel clones also get completely disjoint string_ids.
        let src_master = find_screen(&list_screens(&mut cfb, 0, false), Some("master"), "Standard").unwrap().clone();
        let src_master_ids = ids_of(&mut cfb, &src_master.dir);
        let cloned_master = clone_master_panel(&mut cfb, 0, "Standard", "Standard_SET5", None).unwrap();
        let cloned_master_ids = ids_of(&mut cfb, &cloned_master.storage_dir);
        assert_eq!(cloned_master_ids.len(), src_master_ids.len());
        assert!(cloned_master_ids.iter().all(|id| !src_master_ids.contains(id)));

        let src_pop = list_screens(&mut cfb, 0, false).into_iter().find(|s| s.group == POPUP).unwrap();
        let (win_name, _) = src_pop.window.clone().unwrap();
        let src_pop_ids = ids_of(&mut cfb, &src_pop.dir);
        let cloned_pop = clone_popup_panel(&mut cfb, 0, &win_name, &src_pop.name, "Pop_SET5", None).unwrap();
        let cloned_pop_ids = ids_of(&mut cfb, &cloned_pop.storage_dir);
        assert_eq!(cloned_pop_ids.len(), src_pop_ids.len());
        assert!(cloned_pop_ids.iter().all(|id| !src_pop_ids.contains(id)));

        // 4. Deleting all cloned LangTable entries (simulating Vijeo online copy/paste/delete on cloned panels)
        // leaves every single original LangTable entry intact.
        let (lang_path, lang_res) = crate::langdb::load(&mut cfb, 0).unwrap();
        let mut lang = lang_res.unwrap();
        lang.batch(|lt| {
            for &id in cloned_base_ids.iter().chain(&cloned_master_ids).chain(&cloned_pop_ids) {
                if lt.has(id) {
                    lt.remove(id)?;
                }
            }
            Ok(())
        })
        .unwrap();
        for (orig_id, orig_txt, orig_font) in &orig_base_texts {
            assert_eq!(lang.text(*orig_id), Some(orig_txt.as_str()));
            assert_eq!(lang.font_of(*orig_id), *orig_font);
        }
        // Restore LangManagerData (before removing cloned entries) and run full validation.
        let _ = lang_path;
        let after_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
        assert_eq!(after_val.errors, before_val.errors, "new validation errors: {:?}", after_val.diagnostics);
    }

    #[test]
    fn cloning_popup_panel_in_folder_preserves_folder_name_and_rename_folder_repairs_corrupt_wep() {
        let p = std::path::Path::new(CORPUS).join("../McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();

        // Create a folder "Modo" inside the existing popup window and clone a popup panel into it.
        let src_pop = list_screens(&mut cfb, 0, false).into_iter().find(|s| s.group == POPUP).unwrap();
        let (win_name, _) = src_pop.window.clone().unwrap();
        let win_dir = src_pop.dir.rsplit_once('/').unwrap().0.to_owned();
        let win_wep = crate::swx::stream(&mut cfb, &format!("{win_dir}/WindowEditorProperties")).unwrap();
        let parent_ns_group = u32_at(&win_wep, 0).unwrap();
        let mut ns = load_ns(&mut cfb).unwrap();
        let (child_group, folder_name_id) = ns.add_child_group(parent_ns_group, "Modo").unwrap();
        let folder_dir = format!("{win_dir}/Folder0");
        cfb.create_storage(&folder_dir).unwrap();
        crate::swx::write_stream(&mut cfb, &format!("{folder_dir}/Version"), &12u32.to_le_bytes()).unwrap();
        crate::swx::write_stream(&mut cfb, &format!("{folder_dir}/WindowList"), &encode_name_list(&[], &[0])).unwrap();
        crate::swx::write_stream(&mut cfb, &format!("{folder_dir}/FolderList"), &encode_name_list(&[], &[0])).unwrap();
        crate::swx::write_stream(
            &mut cfb,
            &format!("{folder_dir}/WindowEditorProperties"),
            &build_folder_wep(child_group, parent_ns_group, "Modo", folder_name_id),
        )
        .unwrap();
        crate::swx::write_stream(&mut cfb, &format!("{win_dir}/FolderList"), &encode_name_list(&["Folder0".into()], &[0])).unwrap();
        save_ns(&mut cfb, &ns).unwrap();

        // Place an initial panel inside Popup/Modo, then clone it with `clone_popup_panel`.
        clone_panel_into_dir(&mut cfb, 0, &src_pop.dir, &folder_dir, true, "Modo_SET3", 10_500, false).unwrap();
        let cloned = clone_popup_panel(&mut cfb, 0, &win_name, "Modo_SET3", "Modo_SET5", Some(10_501)).unwrap();
        assert_eq!(cloned.name, "Modo_SET5");
        assert_eq!(cloned.path, format!("Modo\\{win_name}\\Modo_SET5"));

        // Folder name "Modo" in WindowEditorProperties must NOT have been corrupted at +0x42.
        let folder_wep = crate::swx::stream(&mut cfb, &format!("{folder_dir}/WindowEditorProperties")).unwrap();
        assert_eq!(bstr_at(&folder_wep, 58).map(|(s, _)| s), Some("Modo".into()));
        // Defensive guard: passing is_folder=false on a folder WEP must refuse instead of overwriting +0x42.
        assert!(wep_panel_counter_offset(&folder_wep, false).is_err());

        let screens_after = list_screens(&mut cfb, 0, false);
        let modo_panels: Vec<&ScreenFile> = screens_after
            .iter()
            .filter(|s| s.group == POPUP && s.folders == vec!["Modo".to_owned()])
            .collect();
        assert_eq!(modo_panels.len(), 2, "expected Modo_SET3 and Modo_SET5 inside folder Modo: {modo_panels:#?}");

        // Simulate the v1.3.0 bug corrupting bytes +0x42..0x46 of "Modo"'s WEP and verify `rename_folder` repairs it.
        let mut corrupt_wep = folder_wep.clone();
        put_u32(&mut corrupt_wep, 0x42, 0x0000_0001);
        crate::swx::write_stream(&mut cfb, &format!("{folder_dir}/WindowEditorProperties"), &corrupt_wep).unwrap();

        let repaired = rename_folder(&mut cfb, 0, Some("popup"), &format!("{win_name}\\Folder0"), "ModoReparado").unwrap();
        assert_eq!(repaired.name, "ModoReparado");
        let fixed_wep = crate::swx::stream(&mut cfb, &format!("{folder_dir}/WindowEditorProperties")).unwrap();
        assert_eq!(bstr_at(&fixed_wep, 58).map(|(s, _)| s), Some("ModoReparado".into()));
        assert!(list_screens(&mut cfb, 0, false)
            .iter()
            .any(|s| s.group == POPUP && s.folders == vec!["ModoReparado".to_owned()] && s.name == "Modo_SET5"));
    }

    #[test]
    fn creates_renames_and_deletes_popup_windows_offline_from_empty_and_existing_targets() {
        // Test BOTH a target with existing popups (McpCarpetas) and one with 0 popups (McpAlarmas).
        for fixture in ["../McpCarpetas.vdz", "../McpAlarmas.vdz"] {
            let p = std::path::Path::new(CORPUS).join(fixture);
            if !p.is_file() {
                continue;
            }
            let mut cfb = crate::swx::open_vdz(&p).unwrap();
            let before_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
            let before_popups = list_screens(&mut cfb, 0, false).into_iter().filter(|s| s.group == POPUP).count();

            let created = create_popup_window(&mut cfb, 0, "Confirmacion").unwrap();
            assert_eq!(created.group, POPUP);
            assert_eq!(created.name, "Confirmacion");
            assert_eq!(created.path, "Confirmacion\\Panel1");
            assert!(created.id >= 10_001);

            // Duplicate popup window name is rejected.
            assert!(create_popup_window(&mut cfb, 0, "confirmacion").is_err());

            // Appears in list_screens, readable via read_panel_objects, renameable, and deletable cleanly.
            let after_list = list_screens(&mut cfb, 0, false);
            assert_eq!(after_list.iter().filter(|s| s.group == POPUP).count(), before_popups + 1);
            let found = find_screen(&after_list, Some("popup"), "Confirmacion\\Panel1").unwrap();
            assert_eq!(found.id, created.id);
            assert_eq!(found.window.as_ref().map(|(w, _)| w.as_str()), Some("Confirmacion"));

            let objs = read_panel_objects(&mut cfb, 0, Some("popup"), "Confirmacion\\Panel1").unwrap();
            assert_eq!(objs.count, 0);

            // Can insert an object into the newly created popup panel offline.
            let items: Vec<vijeo_core::PanelInsertItem> = serde_json::from_value(serde_json::json!([
                { "create": { "type": "text", "text": "Confirmar?" }, "x": 10, "y": 10, "name": "TxtConfirm" }
            ]))
            .unwrap();
            let ins = crate::panel_ops::insert_panel_offline(&mut cfb, 0, Some("popup"), "Confirmacion\\Panel1", &items, None, false).unwrap();
            assert!(ins.applied);
            assert_eq!(ins.objects.len(), 1);

            // Rename and then delete the popup window cleanly.
            let ren = rename_panel(&mut cfb, 0, Some("popup"), "Confirmacion", "Confirmar").unwrap();
            assert_eq!(ren.name, "Confirmar");
            assert!(find_screen(&list_screens(&mut cfb, 0, false), Some("popup"), "Confirmar\\Panel1").is_ok());

            // Full CFB reopen + validation passes with 0 new errors.
            let bytes = crate::swx::into_bytes(cfb).unwrap();
            let mut reopened = cfb::CompoundFile::open(std::io::Cursor::new(bytes)).unwrap();
            let after_val = crate::vdz_validate::validate_cfb(&mut reopened, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
            assert_eq!(after_val.errors, before_val.errors, "{fixture}: {:?}", after_val.diagnostics);

            let del = delete_panel(&mut reopened, 0, Some("popup"), "Confirmar", false).unwrap();
            assert_eq!(del.name, "Confirmar");
            assert_eq!(list_screens(&mut reopened, 0, false).into_iter().filter(|s| s.group == POPUP).count(), before_popups);
        }
    }
}
