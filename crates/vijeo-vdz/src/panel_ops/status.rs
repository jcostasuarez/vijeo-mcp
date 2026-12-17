//! `StatusFlags`, `ObjectID`, navigation over [PanelObjects], and offline context (`TagDb`, scripts, and references).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::objects::{strings_in, Node, ObjPath, PanelObjects};
use crate::screens::{self, ScreenFile};
use crate::tagdb::TagDb;
use crate::widgets::build::RefKind;

use super::Cfb;

// ---------------------------------------------------------------------------------------------------------------
// StatusFlags: panel variable dependencies `(1)<oid>` and resources (`RL:...`, `LG:...`)
// ---------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct StatusFlags {
    flags: u32,
    version: u16,
    pub(super) deps: Vec<String>,
    pub(super) tail: Vec<u8>,
}

impl StatusFlags {
    pub(super) fn empty() -> Self {
        StatusFlags { flags: 0, version: 2, deps: Vec::new(), tail: vec![0, 0, 0, 0, 0] }
    }

    pub(super) fn parse(b: &[u8]) -> Result<Self, String> {
        if b.len() < 8 {
            return Err("StatusFlags is too short".into());
        }
        let flags = u32::from_le_bytes(b[0..4].try_into().unwrap());
        let version = u16::from_le_bytes(b[4..6].try_into().unwrap());
        let n = u16::from_le_bytes(b[6..8].try_into().unwrap()) as usize;
        let mut p = 8;
        let mut deps = Vec::with_capacity(n);
        for _ in 0..n {
            if p + 4 > b.len() {
                return Err("StatusFlags truncated while reading dependencies".into());
            }
            let len = u32::from_le_bytes(b[p..p + 4].try_into().unwrap()) as usize;
            p += 4;
            if len < 2 || !len.is_multiple_of(2) || p + len > b.len() {
                return Err("StatusFlags: invalid dependency string".into());
            }
            let body = &b[p..p + len];
            if body[len - 2..] != [0, 0] {
                return Err("StatusFlags: dependency missing NUL terminator".into());
            }
            let units: Vec<u16> = body[..len - 2].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            deps.push(String::from_utf16(&units).map_err(|_| "StatusFlags: invalid UTF-16".to_owned())?);
            p += len;
        }
        Ok(StatusFlags { flags, version, deps, tail: b[p..].to_vec() })
    }

    pub(super) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + self.deps.len() * 16 + self.tail.len());
        out.extend_from_slice(&self.flags.to_le_bytes());
        out.extend_from_slice(&self.version.to_le_bytes());
        out.extend_from_slice(&(self.deps.len() as u16).to_le_bytes());
        for s in &self.deps {
            let mut u: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
            u.extend_from_slice(&[0, 0]);
            out.extend_from_slice(&(u.len() as u32).to_le_bytes());
            out.extend_from_slice(&u);
        }
        out.extend_from_slice(&self.tail);
        out
    }

    /// Replaces variable entries `(1)<oid>` while preserving the rest (`RL:...`, `LG:...`).
    pub(super) fn update_var_deps(&mut self, var_ids: &[u32]) {
        let non_vars: Vec<String> = self.deps.iter().filter(|s| !s.starts_with("(1)")).cloned().collect();
        let mut next = Vec::with_capacity(var_ids.len() + non_vars.len());
        let mut seen = BTreeSet::new();
        for &id in var_ids {
            if seen.insert(id) {
                next.push(format!("(1){id}"));
            }
        }
        next.extend(non_vars);
        self.deps = next;
    }
}

/// Extracts all variable OIDs (`{T,2:1.<id>,...}` and `{T,3:1.<id>.<m>,...}`) referenced in the panel.
pub(super) fn collect_panel_var_ids(panel: &PanelObjects) -> Vec<u32> {
    fn visit(n: &Node, out: &mut Vec<u32>, seen: &mut BTreeSet<u32>) {
        for s in strings_in(&n.own_bytes(), 0) {
            let mut rest = s.as_str();
            while let Some(i) = rest.find("{T,") {
                rest = &rest[i + 3..];
                let Some(end) = rest.find('}') else { break };
                let body = &rest[..end];
                rest = &rest[end..];
                if let Some((_, tail)) = body.split_once(":1.") {
                    if let Some((ids, _)) = tail.split_once(',') {
                        if let Some(id) = ids.split('.').next().and_then(|x| x.parse::<u32>().ok()) {
                            if id != 0 && seen.insert(id) {
                                out.push(id);
                            }
                        }
                    }
                }
            }
        }
        for (_, c) in n.children() {
            visit(c, out, seen);
        }
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for (_, n) in &panel.objects {
        visit(n, &mut out, &mut seen);
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// ObjectID and navigation over PanelObjects
// ---------------------------------------------------------------------------------------------------------------

pub(super) fn node_object_id(n: &Node) -> u32 {
    let b = match n {
        Node::Leaf(v) => v,
        Node::Group { head, .. } => head,
    };
    b.get(17..21).map(|s| u32::from_le_bytes(s.try_into().unwrap())).unwrap_or(0)
}

fn set_node_object_id(n: &mut Node, id: u32) {
    let b = match n {
        Node::Leaf(v) => v,
        Node::Group { head, .. } => head,
    };
    if b.len() >= 21 {
        b[17..21].copy_from_slice(&id.to_le_bytes());
    }
}

pub(crate) fn max_object_id(panel: &PanelObjects) -> u32 {
    fn go(n: &Node, max_id: &mut u32) {
        *max_id = (*max_id).max(node_object_id(n));
        for (_, c) in n.children() {
            go(c, max_id);
        }
    }
    let mut max_id = 0;
    for (_, n) in &panel.objects {
        go(n, &mut max_id);
    }
    max_id
}

/// Allocate IDs from the greater of the persisted counter and the live
/// tree. Commit alongside GraphicalObject, only on a non-dry-run write.
pub(super) struct ObjectIds {
    path: String,
    bytes: Vec<u8>,
    at: usize,
    last: u32,
}

impl ObjectIds {
    pub(super) fn read(cfb: &mut Cfb, dir: &str, panel: &PanelObjects) -> Result<Self, String> {
        let path = format!("{dir}/WindowObject");
        let bytes = crate::swx::stream(cfb, &path).ok_or_else(|| format!("missing {path}"))?;
        let (at, stored) = screens::panel_object_counter(&bytes).ok_or_else(|| format!("unknown counter format in {path}"))?;
        Ok(Self { path, bytes, at, last: stored.max(max_object_id(panel)) })
    }

    pub(super) fn allocate(&mut self) -> Result<u32, String> {
        self.last = self.last.checked_add(1).ok_or("panel object ID counter exhausted")?;
        Ok(self.last)
    }

    pub(super) fn assign(&mut self, node: &mut Node) -> Result<(), String> {
        set_node_object_id(node, self.allocate()?);
        if let Node::Group { children, .. } = node {
            for (_, child) in children {
                self.assign(child)?;
            }
        }
        Ok(())
    }

    pub(super) fn commit(mut self, cfb: &mut Cfb) -> Result<(), String> {
        self.bytes[self.at..self.at + 4].copy_from_slice(&self.last.to_le_bytes());
        crate::swx::write_stream(cfb, &self.path, &self.bytes).map_err(|e| e.to_string())
    }
}

pub(super) fn panel_walk(panel: &PanelObjects) -> Vec<(ObjPath, String)> {
    fn go(n: &Node, idx: ObjPath, prefix: &str, out: &mut Vec<(ObjPath, String)>) {
        let path = if prefix.is_empty() { n.name() } else { format!("{prefix}/{}", n.name()) };
        out.push((idx.clone(), path.clone()));
        for (i, (_, c)) in n.children().iter().enumerate() {
            let mut ci = idx.clone();
            ci.push(i);
            go(c, ci, &path, out);
        }
    }
    let mut out = Vec::new();
    for (i, (_, n)) in panel.objects.iter().enumerate() {
        go(n, vec![i], "", &mut out);
    }
    out
}

pub(super) fn panel_resolve(panel: &PanelObjects, want: &str) -> Result<ObjPath, String> {
    let want = want.trim().trim_matches('/');
    let all = panel_walk(panel);
    let exact: Vec<&(ObjPath, String)> = all.iter().filter(|(_, p)| p == want).collect();
    if exact.len() == 1 {
        return Ok(exact[0].0.clone());
    }
    let by_name: Vec<&(ObjPath, String)> =
        if want.contains('/') { exact } else { all.iter().filter(|(_, p)| p.rsplit('/').next() == Some(want)).collect() };
    match by_name.len() {
        1 => Ok(by_name[0].0.clone()),
        0 => {
            let some: Vec<&str> = all.iter().take(40).map(|(_, p)| p.as_str()).collect();
            Err(format!("no object named '{want}' in the panel (found: {})", some.join(", ")))
        }
        _ => {
            let paths: Vec<&str> = by_name.iter().map(|(_, p)| p.as_str()).collect();
            Err(format!("'{want}' is ambiguous: specify the full path ({})", paths.join(", ")))
        }
    }
}

pub(super) fn panel_node<'a>(panel: &'a PanelObjects, path: &[usize]) -> &'a Node {
    let mut n = &panel.objects[path[0]].1;
    for &i in &path[1..] {
        n = &n.children()[i].1;
    }
    n
}

pub(super) fn panel_node_mut<'a>(panel: &'a mut PanelObjects, path: &[usize]) -> &'a mut Node {
    let mut n = &mut panel.objects[path[0]].1;
    for &i in &path[1..] {
        n = match n {
            Node::Group { children, .. } => &mut children[i].1,
            Node::Leaf(_) => unreachable!("path traverses a non-group object"),
        };
    }
    n
}

pub(super) fn panel_refit_ancestors(panel: &mut PanelObjects, path: &[usize]) -> Result<(), String> {
    for len in (1..path.len()).rev() {
        let n = panel_node_mut(panel, &path[..len]);
        if let Node::Group { children, .. } = n {
            let mut u = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
            for (_, c) in children.iter() {
                let r = c.rect();
                u = [u[0].min(r[0]), u[1].min(r[1]), u[2].max(r[2]), u[3].max(r[3])];
            }
            n.set_rect(u)?;
        }
    }
    Ok(())
}

pub(super) fn panel_remove(panel: &mut PanelObjects, path: &[usize]) -> Result<Node, String> {
    if path.len() == 1 {
        return Ok(panel.objects.remove(path[0]).1);
    }
    let parent = panel_node_mut(panel, &path[..path.len() - 1]);
    let Node::Group { children, .. } = parent else { unreachable!() };
    if children.len() == 1 {
        return Err(format!("it is the only object in group '{}': delete the group instead", parent.name()));
    }
    let (_, n) = children.remove(*path.last().unwrap());
    let mut anc = path[..path.len() - 1].to_vec();
    anc.push(0);
    panel_refit_ancestors(panel, &anc)?;
    Ok(n)
}


// ---------------------------------------------------------------------------------------------------------------
// Offline context for panels and script compilation
// ---------------------------------------------------------------------------------------------------------------

pub(super) fn load_tagdb(cfb: &mut Cfb, target_index: usize) -> Result<TagDb, String> {
    let t = crate::swx::stream(cfb, "/Services/TagDatabase").ok_or(".SwxCF is missing /Services/TagDatabase")?;
    let ns = crate::swx::stream(cfb, "/Services/NameServer").ok_or(".SwxCF is missing /Services/NameServer")?;
    let mut db = TagDb::parse(t, ns).map_err(|e| e.to_string())?;
    db.select(target_index).map_err(|e| e.to_string())?;
    Ok(db)
}

pub(super) fn compile_offline_scripts(
    db: &TagDb,
    all_screens: &[ScreenFile],
    sources: &[String],
    frame_dir: Option<&Path>,
) -> Result<BTreeMap<String, String>, String> {
    let mut unique = Vec::new();
    for s in sources {
        if !unique.contains(s) {
            unique.push(s.clone());
        }
    }
    if unique.is_empty() {
        return Ok(BTreeMap::new());
    }
    let dir = frame_dir.ok_or("action scripts require `frame_dir` with ScriptEngine.dll to compile offline")?;
    if !crate::script::is_available(dir) {
        return Err(format!("ScriptEngine.dll was not found in {}", dir.display()));
    }
    let symbols = crate::script::symbols_from_tagdb(db);
    let mut objects = Vec::new();
    for s in all_screens {
        objects.push((s.name.clone(), "LPanel".to_owned()));
        if let Some((wname, _)) = &s.window {
            objects.push((wname.clone(), "LPopupWindow".to_owned()));
        }
    }
    let compiled = crate::script::compile_with_objects(dir, &symbols, &objects, &unique).map_err(|e| e.to_string())?;
    let mut out = BTreeMap::new();
    for (src, res) in unique.into_iter().zip(compiled) {
        if let Some(java) = res.compiled {
            out.insert(src, java);
        } else {
            let msgs: Vec<String> = res.errors.iter().map(|m| format!("L{}:{}: {}", m.line, m.column, m.message)).collect();
            return Err(format!("script failed to compile: {}", msgs.join("; ")));
        }
    }
    Ok(out)
}

pub(super) fn resolve_offline_ref(
    all_screens: &[ScreenFile],
    compiled: &BTreeMap<String, String>,
    kind: RefKind,
    query: &str,
) -> Result<String, String> {
    match kind {
        RefKind::Base => {
            let s = screens::find_screen(all_screens, Some(screens::BASE), query)?;
            Ok(s.id.to_string())
        }
        RefKind::Popup => {
            let s = screens::find_screen(all_screens, Some(screens::POPUP), query)?;
            Ok(s.id.to_string())
        }
        RefKind::Script => compiled
            .get(query)
            .cloned()
            .ok_or_else(|| "script could not be compiled offline".into()),
    }
}

pub(crate) fn comp_dir_of(panel_dir: &str) -> String {
    if let Some((c, _)) = panel_dir.split_once("/WindowList/") {
        return c.to_owned();
    }
    if let Some((c, _)) = panel_dir.split_once("/PopupWindowList/") {
        return c.to_owned();
    }
    panel_dir.to_owned()
}

