//! Reader for a project's public XML (`.vxml` from Export Project, public.xsd): variables, panels,
//! actions, and cross-references. Replaces the HTML reports of `GenerateAllReports`, which without COM
//! Vijeo only displays inside its own window.
//!
//! Structure (6.3.0.103): `<Project Name>` -> `<Target Name Model Type>` -> `Variables` (nested `Folder` and
//! `Variable Name Type Source DeviceAddress...` with `<Description>`), `Actions/Action` (`Trigger` + operations:
//! `Script`, `Bit`, `Decision`...) and `GraphicalPanels` (`BasePanels/Panel`, `MasterPanels/MasterPanel`,
//! `PopupWindows/Window`, with optional `Folder` and per-panel `Actions`).

use std::collections::{BTreeMap, BTreeSet};

use roxmltree::{Document, Node};
use vijeo_core::{ActionInfo, CrossReference, PanelReport, PanelRef, VariableInfo, VijeoError, VijeoResult};

pub fn parse(text: &str) -> VijeoResult<Document<'_>> {
    Document::parse_with_options(text, roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() })
        .map_err(|e| VijeoError::Internal(format!("XML exported by Vijeo is invalid: {e}")))
}

fn elements<'a, 'i>(n: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    n.children().filter(|c| c.is_element())
}

fn child<'a, 'i>(n: Node<'a, 'i>, tag: &str) -> Option<Node<'a, 'i>> {
    elements(n).find(|c| c.has_tag_name(tag))
}

fn attr(n: Node, name: &str) -> Option<String> {
    n.attribute(name).map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned)
}

fn text_of(n: Node) -> Option<String> {
    let t: String = n.descendants().filter(|d| d.is_text()).filter_map(|d| d.text()).collect();
    let t = t.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

/// Project name (`<Project Name>`).
pub fn project_name(doc: &Document) -> Option<String> {
    attr(doc.root_element(), "Name")
}

/// Project targets, in XML order.
pub fn targets<'a, 'i>(doc: &'a Document<'i>) -> Vec<Node<'a, 'i>> {
    let root = doc.root_element();
    // Some XML exports wrap targets inside <Targets>.
    let holder = child(root, "Targets").unwrap_or(root);
    elements(holder).filter(|n| n.has_tag_name("Target")).collect()
}

pub fn target_name(t: Node) -> String {
    attr(t, "Name").unwrap_or_default()
}

/// Selected targets: all of them, or the one named `wanted` (case-insensitive).
pub fn select_targets<'a, 'i>(doc: &'a Document<'i>, wanted: Option<&str>) -> VijeoResult<Vec<Node<'a, 'i>>> {
    let all = targets(doc);
    let Some(w) = wanted else { return Ok(all) };
    let found: Vec<_> = all.into_iter().filter(|t| target_name(*t).eq_ignore_ascii_case(w)).collect();
    if found.is_empty() {
        return Err(VijeoError::TargetNotFound(w.to_owned()));
    }
    Ok(found)
}

// ---------- variables ----------

/// Target variables with their full dotted name (`Folder.Subfolder.Variable`, as used in scripts).
pub fn variables(t: Node) -> Vec<VariableInfo> {
    let target = target_name(t);
    let mut out = Vec::new();
    if let Some(vars) = child(t, "Variables") {
        collect_variables(vars, "", &target, &mut out);
    }
    out
}

/// Target variables with their types for the script compiler (`crate::script`): primitives (`BOOL`, `INTEGER`,
/// `REAL`, `STRING`), structure instances (`BaseTag`), and their members with types from `<DataTypes>`. Other
/// types are omitted: a script referencing them does not compile.
pub fn script_symbols(t: Node) -> Vec<(String, String)> {
    let mut structs: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let root = t.ancestors().find(|a| a.has_tag_name("Project"));
    if let Some(dt) = root.and_then(|r| child(r, "DataTypes")) {
        for s in elements(dt).filter(|s| s.has_tag_name("StructureType")) {
            let members = elements(s)
                .filter(|e| e.has_tag_name("StructureElement"))
                .filter_map(|e| Some((attr(e, "Name")?, attr(e, "Type").unwrap_or_default())))
                .collect();
            if let Some(n) = attr(s, "Name") {
                structs.insert(n, members);
            }
        }
    }
    let mut out = Vec::new();
    for v in variables(t) {
        if let Some(ms) = structs.get(&v.data_type) {
            out.push((v.name.clone(), "BaseTag".to_owned()));
            out.extend(ms.iter().filter_map(|(m, ty)| Some((format!("{}.{m}", v.name), crate::script::symbol_type(ty)?.to_owned()))));
        } else if let Some(ty) = crate::script::symbol_type(&v.data_type) {
            out.push((v.name, ty.to_owned()));
        }
    }
    out
}

/// Names usable as a variable in an object: target variables and members of structured variables
/// (`Var.member`), both inline inside the variable and from its type definition in `<DataTypes>`.
pub fn variable_names(t: Node) -> Vec<String> {
    let mut structs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let root = t.ancestors().find(|a| a.has_tag_name("Project"));
    if let Some(dt) = root.and_then(|r| child(r, "DataTypes")) {
        for s in elements(dt).filter(|s| s.has_tag_name("StructureType")) {
            let members = elements(s).filter(|e| e.has_tag_name("StructureElement")).filter_map(|e| attr(e, "Name")).collect();
            if let Some(n) = attr(s, "Name") {
                structs.insert(n, members);
            }
        }
    }
    let mut out = Vec::new();
    for v in variables(t) {
        if let Some(ms) = v.extra.get("Members") {
            out.extend(ms.split(", ").map(|m| format!("{}.{m}", v.name)));
        }
        if let Some(ms) = structs.get(&v.data_type) {
            out.extend(ms.iter().map(|m| format!("{}.{m}", v.name)));
        }
        out.push(v.name);
    }
    out
}

fn collect_variables(n: Node, prefix: &str, target: &str, out: &mut Vec<VariableInfo>) {
    for c in elements(n) {
        let Some(name) = attr(c, "Name") else { continue };
        let full = if prefix.is_empty() { name } else { format!("{prefix}.{name}") };
        if c.has_tag_name("Folder") {
            collect_variables(c, &full, target, out);
        } else if c.has_tag_name("Variable") {
            out.push(variable(c, full, target));
        }
    }
}

/// Attributes that have a dedicated field or carry no extra info (default values).
const VARIABLE_FIELDS: [&str; 5] = ["Name", "Type", "Source", "DeviceAddress", "LogUserOperations"];

fn variable(v: Node, name: String, target: &str) -> VariableInfo {
    let mut extra = BTreeMap::new();
    for a in v.attributes() {
        let (k, val) = (a.name(), a.value().trim());
        let default = matches!((k, val), ("Sharing", "None") | ("Retentive", "Disabled") | (_, ""));
        if !VARIABLE_FIELDS.contains(&k) && !default {
            extra.insert(k.to_owned(), val.to_owned());
        }
    }
    if let Some(scaling) = child(v, "DataScaling") {
        extra.insert("DataScaling".into(), "Enabled".into());
        for field in ["RawMin", "RawMax", "ScaledMin", "ScaledMax"] {
            if let Some(value) = attr(scaling, field) {
                extra.insert(field.into(), value);
            }
        }
    }
    // Structured variables (e.g., `Authorization`): their members are untyped <Variable> children.
    let members: Vec<String> = elements(v).filter(|c| c.has_tag_name("Variable")).filter_map(|c| attr(c, "Name")).collect();
    if !members.is_empty() {
        extra.insert("Members".into(), members.join(", "));
    }
    let refs: Vec<String> = elements(v).filter(|c| c.has_tag_name("Reference")).filter_map(|c| attr(c, "ReferenceString")).collect();
    if !refs.is_empty() {
        extra.insert("Reference".into(), refs.join("; "));
    }
    let alarms = elements(v).filter(|c| c.has_tag_name("Alarm")).count();
    if alarms > 0 {
        extra.insert("Alarms".into(), alarms.to_string());
    }
    // Alarm (for a BOOL: a single one): enabled if it has a trigger condition or severity; disabled ones only carry the message.
    if let Some(a) = elements(v).find(|c| c.has_tag_name("Alarm")) {
        let enabled = ["AlarmTriggerCondition", "AlarmSeverity"].iter().any(|k| a.attribute(*k).is_some());
        extra.insert("Alarm".into(), if enabled { "Enabled" } else { "Disabled" }.into());
        if let Some(m) = child(a, "Message").and_then(text_of).filter(|m| !m.is_empty()) {
            extra.insert("AlarmMessage".into(), m);
        }
        for k in ["AlarmGroup", "AlarmSeverity", "AlarmTriggerCondition"] {
            if let Some(val) = attr(a, k).filter(|_| enabled) {
                extra.insert(k.into(), val);
            }
        }
    }
    VariableInfo {
        target: target.to_owned(),
        name,
        data_type: attr(v, "Type").unwrap_or_default(),
        source: attr(v, "Source").unwrap_or_default(),
        address: attr(v, "DeviceAddress"),
        description: child(v, "Description").and_then(text_of),
        extra,
    }
}

// ---------- actions ----------

/// Global actions of the target.
pub fn global_actions(t: Node) -> Vec<ActionInfo> {
    actions_of(t, &target_name(t))
}

fn actions_of(n: Node, target: &str) -> Vec<ActionInfo> {
    let Some(list) = child(n, "Actions") else { return Vec::new() };
    elements(list).filter(|a| a.has_tag_name("Action")).enumerate().map(|(i, a)| action(a, i as u32 + 1, target)).collect()
}

fn action(a: Node, index: u32, target: &str) -> ActionInfo {
    let trigger = child(a, "Trigger");
    let trigger_text = trigger
        .map(|t| {
            let kind = attr(t, "TriggerType").unwrap_or_default();
            let when = attr(t, "TriggerCondition").or_else(|| attr(t, "TriggerEvent"));
            let mut s = match when {
                Some(w) if !kind.is_empty() => format!("{kind} - {w}"),
                Some(w) => w,
                None => kind,
            };
            if let Some(v) = attr(t, "TriggerVariable") {
                s.push_str(&format!(", {v}"));
            }
            s
        })
        .unwrap_or_default();
    let ops: Vec<Node> = elements(a).filter(|c| !c.has_tag_name("Trigger")).collect();
    let kind = (!ops.is_empty()).then(|| ops.iter().map(|o| o.tag_name().name()).collect::<Vec<_>>().join(", "));
    let body = (!ops.is_empty()).then(|| ops.iter().map(|o| operation(*o)).collect::<Vec<_>>().join("\n"));
    ActionInfo {
        target: target.to_owned(),
        index: Some(index),
        trigger: trigger_text,
        description: trigger.and_then(|t| attr(t, "Description")),
        interlock: attr(a, "InterlockVariable"),
        kind,
        body,
    }
}

/// Operation text: the source code for a script; otherwise `Tag(attr=value, ...)` with its children.
fn operation(o: Node) -> String {
    if o.has_tag_name("Script") {
        return o.text().map(|s| s.trim_end().to_owned()).unwrap_or_default();
    }
    let attrs: Vec<String> = o.attributes().filter(|a| a.name() != "InternalID").map(|a| format!("{}={}", a.name(), a.value())).collect();
    let mut s = format!("{}({})", o.tag_name().name(), attrs.join(", "));
    let kids: Vec<String> = elements(o).map(operation).collect();
    if !kids.is_empty() {
        s.push_str(&format!(" {{ {} }}", kids.join("; ")));
    }
    s
}

// ---------- panels ----------

/// (container, element, Vijeo report group name, prefix for `vdz_panel_list`).
const PANEL_GROUPS: [(&str, &str, &str, Option<&str>); 3] = [
    ("BasePanels", "Panel", "Base Panels", Some("BP:")),
    ("MasterPanels", "MasterPanel", "Master Panels", None),
    ("PopupWindows", "Window", "Popup Windows", None),
];

/// Base panels, master panels, and popup windows with their panel actions.
pub fn panels(t: Node) -> Vec<PanelReport> {
    let target = target_name(t);
    let mut out = Vec::new();
    let Some(gp) = child(t, "GraphicalPanels") else { return out };
    for (holder, tag, group, prefix) in PANEL_GROUPS {
        if let Some(h) = child(gp, holder) {
            collect_panels(h, tag, "", &mut |path, p| {
                out.push(PanelReport {
                    target: target.clone(),
                    group: group.to_owned(),
                    name: attr(p, "Name").unwrap_or_default(),
                    path: path.to_owned(),
                    panel_ref: prefix.map(|x| format!("{x}\\{path}")),
                    actions: actions_of(p, &target),
                })
            });
        }
    }
    out
}

fn collect_panels<'a, 'i>(n: Node<'a, 'i>, tag: &str, prefix: &str, f: &mut dyn FnMut(&str, Node<'a, 'i>)) {
    for c in elements(n) {
        let Some(name) = attr(c, "Name") else { continue };
        let path = if prefix.is_empty() { name } else { format!("{prefix}\\{name}") };
        // Vijeo exports screen folders as `<PanelFolder>` (verified with `live_offline_panel_list`).
        if c.tag_name().name().ends_with("Folder") {
            collect_panels(c, tag, &path, f);
        } else if c.has_tag_name(tag) {
            f(&path, c);
        }
    }
}

/// Panel with its internal id (`ID="P2"` in XML), as stored by Change Panel and popup window actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelId {
    /// `Base Panels`, `Master Panels`, or `Popup Windows`.
    pub group: String,
    /// Path within the group (`Folder\Panel`).
    pub path: String,
    pub name: String,
    /// `P2`, `P10001`...
    pub id: String,
    /// Popup windows: name of the containing window (`<Window Name=...>`); empty for others.
    pub window: String,
}

/// Base panels, master panels, and popup windows with their ids. A popup window (`<Window WindowID="W1">`) does not
/// have a panel id; its child panels (`<Panels><Panel ID="P10001">`) do, and those are what actions open and close;
/// their path is `Folder\Window\Panel`.
pub fn panel_ids(t: Node) -> Vec<PanelId> {
    let mut out = Vec::new();
    let Some(gp) = child(t, "GraphicalPanels") else { return out };
    for (holder, tag, group, _) in PANEL_GROUPS {
        if let Some(h) = child(gp, holder) {
            collect_panels(h, tag, "", &mut |path, p| {
                let name = attr(p, "Name").unwrap_or_default();
                if let Some(id) = attr(p, "ID") {
                    out.push(PanelId { group: group.to_owned(), path: path.to_owned(), name, id, window: String::new() });
                } else if tag == "Window" {
                    // <Window><Panels><Panel ID="P10001">…
                    for c in child(p, "Panels").into_iter().flat_map(elements).filter(|c| c.has_tag_name("Panel")) {
                        if let (Some(id), Some(pn)) = (attr(c, "ID"), attr(c, "Name")) {
                            out.push(PanelId { group: group.to_owned(), path: format!("{path}\\{pn}"), name: pn, id, window: name.clone() });
                        }
                    }
                }
            });
        }
    }
    out
}
/// Screen that can be renamed or deleted from the Navigator: a base panel or a popup window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    pub popup: bool,
    /// Path within the group (`Folder\Panel`; for popups, `Folder\Window`).
    pub path: String,
    pub name: String,
    /// Navigator number (`21: RFID_1`, `1: ComErrorCodes`): PanelID for base panels, WindowID for popups.
    pub number: u32,
    /// Ids stored by actions (`P21`; for popups, the ids of their panels: `P10001`).
    pub panel_ids: Vec<String>,
}

/// Base panels and popup windows of the target, with their ids.
pub fn screens(t: Node) -> Vec<Screen> {
    let mut out = Vec::new();
    let Some(gp) = child(t, "GraphicalPanels") else { return out };
    let num = |s: Option<String>, prefix: char| s.and_then(|s| s.strip_prefix(prefix).and_then(|n| n.parse().ok()));
    if let Some(h) = child(gp, "BasePanels") {
        collect_panels(h, "Panel", "", &mut |path, p| {
            if let (Some(id), Some(number)) = (attr(p, "ID"), num(attr(p, "ID"), 'P')) {
                out.push(Screen { popup: false, path: path.to_owned(), name: attr(p, "Name").unwrap_or_default(), number, panel_ids: vec![id] });
            }
        });
    }
    if let Some(h) = child(gp, "PopupWindows") {
        collect_panels(h, "Window", "", &mut |path, w| {
            if let Some(number) = num(attr(w, "WindowID"), 'W') {
                let panel_ids = child(w, "Panels").into_iter().flat_map(elements).filter(|c| c.has_tag_name("Panel")).filter_map(|c| attr(c, "ID")).collect();
                out.push(Screen { popup: true, path: path.to_owned(), name: attr(w, "Name").unwrap_or_default(), number, panel_ids });
            }
        });
    }
    out
}

/// Where any of the panel `ids` (`P21`) is referenced: target attributes with that exact value
/// (`ChangePanelID`, `PopupPanelID`, `InitialPanelID`, security...) outside the panels themselves
/// (anything inside, such as a popup's own close button, is deleted with them).
pub fn panel_id_references(t: Node, ids: &[String]) -> Vec<String> {
    let own = |n: &Node| n.ancestors().any(|a| a.has_tag_name("Panel") && a.attribute("ID").is_some_and(|id| ids.iter().any(|x| x == id)));
    let mut out = Vec::new();
    for n in t.descendants().filter(|n| n.is_element() && !own(n)) {
        for a in n.attributes() {
            if a.name() != "ID" && ids.iter().any(|id| id == a.value()) {
                out.push(format!("{} @{}", location(n), a.name()));
            }
        }
    }
    out
}


/// Paths of base panels (`BP:\Panel`, `BP:\Folder\Panel`).
pub fn base_panel_refs(t: Node) -> Vec<PanelRef> {
    panels(t).into_iter().filter_map(|p| p.panel_ref).map(|path| PanelRef { path }).collect()
}

// ---------- cross-references ----------

/// Attributes that are never variable references.
const NOT_REFERENCES: [&str; 6] = ["Name", "ID", "InternalID", "Type", "Description", "ResourceID"];

/// Where each variable in the target appears: in attributes and text nodes (scripts, expressions) across the
/// rest of the XML, as a full identifier (`Folder.Variable`, optionally followed by `.method()`).
pub fn cross_references(t: Node) -> Vec<CrossReference> {
    let target = target_name(t);
    let vars: Vec<VariableInfo> = variables(t);
    let names: BTreeSet<&str> = vars.iter().map(|v| v.name.as_str()).collect();
    let mut refs: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    let mut add = |text: &str, here: &dyn Fn() -> String| {
        // `$Folder.Sub$.member` (object placeholder) resolves to `Folder.Sub.member`. Runtime templates
        // like `Folder.%s.member` are resolved at runtime and not counted.
        let text = text.replace('$', "");
        for token in identifiers(&text) {
            // `Folder.Var.getIntValue` -> the variable is the longest existing prefix.
            let mut cut = token.len();
            loop {
                let cand = &token[..cut];
                if let Some(n) = names.get(cand) {
                    refs.entry(n).or_default().insert(here());
                    break;
                }
                match cand.rfind('.') {
                    Some(i) => cut = i,
                    None => break,
                }
            }
        }
    };
    for n in t.descendants().filter(|n| n.is_element()) {
        // The variable's or folder's own definition is not a usage.
        let own_definition = n.has_tag_name("Variable") || n.has_tag_name("Folder");
        for a in n.attributes() {
            if NOT_REFERENCES.contains(&a.name()) || (own_definition && a.name() == "Name") {
                continue;
            }
            add(a.value(), &|| format!("{} @{}", location(n), a.name()));
        }
        for txt in n.children().filter(|c| c.is_text()) {
            if let Some(s) = txt.text() {
                add(s, &|| location(n));
            }
        }
    }
    vars.iter()
        .map(|v| {
            let mut references: Vec<String> = refs.get(v.name.as_str()).map(|s| s.iter().cloned().collect()).unwrap_or_default();
            if let Some(n) = v.extra.get("Alarms") {
                references.push(format!("Variables › Variable «{}» › Alarm ({n})", v.name));
            }
            CrossReference { target: target.clone(), variable: v.name.clone(), references }
        })
        .collect()
}

// ---------- scripts ----------

/// Target scripts (global and panel actions, objects, alarms...): (location, `ScriptType`, source).
pub fn scripts(t: Node) -> Vec<(String, Option<String>, String)> {
    t.descendants()
        .filter(|n| n.is_element() && n.has_tag_name("Script"))
        .map(|n| (location(n), attr(n, "ScriptType"), n.text().unwrap_or_default().to_owned()))
        .collect()
}

/// Variables (including structure members) and names of all other target objects, for linting scripts.
pub fn lint_context(t: Node) -> crate::lint::Context {
    let mut ctx = crate::lint::Context::default();
    for v in variables(t) {
        if let Some(members) = v.extra.get("Members") {
            for m in members.split(", ") {
                ctx.add_variable(&format!("{}.{m}", v.name), "");
            }
        }
        ctx.add_variable(&v.name, &v.data_type);
    }
    let in_variables = |n: Node| n.ancestors().any(|a| a.has_tag_name("Variables"));
    for n in t.descendants().filter(|n| n.is_element() && !in_variables(*n)) {
        if let Some(name) = attr(n, "Name") {
            ctx.add_object(&name);
        }
    }
    ctx
}

/// Name of the project's first language (`<UserLanguage Name="English" UserLanguageID="L1">`).
pub fn first_language(doc: &Document) -> Option<String> {
    let langs: Vec<Node> = doc.descendants().filter(|n| n.has_tag_name("UserLanguage")).collect();
    langs.iter().find(|n| n.attribute("UserLanguageID") == Some("L1")).or(langs.first()).and_then(|n| attr(*n, "Name"))
}

/// Dotted identifiers (`a.b.c`) in a string.
pub(crate) fn identifiers(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')).map(|t| t.trim_matches('.')).filter(|t| t.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_'))
}

/// Human-readable path of an element within its target: section and named elements
/// (`GraphicalPanels › Panel «Start» › Switch «Switch1»`); unnamed actions are numbered.
fn location(n: Node) -> String {
    let mut chain: Vec<Node> = n.ancestors().filter(|a| a.is_element()).take_while(|a| !a.has_tag_name("Target")).collect();
    chain.reverse();
    let mut parts = Vec::new();
    for (i, a) in chain.iter().enumerate() {
        let tag = a.tag_name().name();
        if let Some(name) = attr(*a, "Name") {
            parts.push(format!("{tag} «{name}»"));
        } else if tag == "Action" {
            // `prev_siblings` starts with the node itself.
            let k = a.prev_siblings().filter(|s| s.has_tag_name("Action")).count();
            parts.push(format!("Action {k}"));
        } else if i == 0 || i + 1 == chain.len() {
            parts.push(tag.to_owned());
        }
    }
    parts.join(" › ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0"?>
<Project Name="Demo" Version="6.3.0.103">
  <Target ID="T1" Model="HMIGTO6310/6315" Name="HMI1" Type="HMIGTO Series">
    <Actions>
      <Action PublishTo="HMIRuntime" InterlockVariable="!Done">
        <Trigger TriggerType="Conditional" TriggerCondition="OnDataChange" TriggerVariable="Ctl.Sec" Description="Sync"></Trigger>
        <Script ScriptType="GlobalActionScript" InternalID="1">Sys.setTime(Ctl.Sec.getIntValue());
</Script>
        <Bit BitOperation="BitSet" DestinationVariable="Done" InternalID="2"></Bit>
      </Action>
    </Actions>
    <GraphicalPanels>
      <BasePanels>
        <Panel Name="Start" ID="P1"><Switch Name="Switch1"><Animation Variable="Ctl.Run"/><Bit DestinationVariable="$Ctl$.Alm"/></Switch>
          <Actions><Action><Trigger TriggerType="Event" TriggerEvent="OnOpen" Description="Open"/><Script ScriptType="WindowScript">Done.write(1);</Script></Action></Actions>
        </Panel>
        <PanelFolder Name="Sub"><Panel Name="Two" ID="P2"/></PanelFolder>
      </BasePanels>
      <MasterPanels><MasterPanel Name="Std" ID="P1000001"/></MasterPanels>
      <PopupWindows><Window Name="Pop" WindowID="W1"><Panels><Panel Name="Panel1" ID="P10001"/></Panels></Window></PopupWindows>
    </GraphicalPanels>
    <Variables>
      <Folder Name="Ctl">
        <Variable Name="Sec" Type="INT" Source="External" Sharing="None" ScanGroup="PLC" DeviceAddress="%MW11" LogUserOperations="Disabled"/>
        <Variable Name="Run" Type="BOOL" Source="External" ScanGroup="PLC" DeviceAddress="%M1"><Description>marcha</Description></Variable>
        <Variable Name="Alm" Type="BOOL" Source="External" ScanGroup="PLC" DeviceAddress="%M2"><Alarm/></Variable>
      </Folder>
      <Variable Name="Done" Type="BOOL" Source="Internal" Sharing="None" InitialValue="0" Retentive="Disabled"/>
      <Variable Name="Unused" Type="DINT" Source="Internal"/>
      <Variable Name="Auth" Type="Authorization" Source="Internal"><Variable Name="UserName"/><Variable Name="Result"/></Variable>
    </Variables>
  </Target>
</Project>"#;

    #[test]
    fn reads_variables() {
        let doc = parse(XML).unwrap();
        let t = targets(&doc)[0];
        let v = variables(t);
        let names: Vec<&str> = v.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["Ctl.Sec", "Ctl.Run", "Ctl.Alm", "Done", "Unused", "Auth"]);
        assert_eq!((v[0].data_type.as_str(), v[0].source.as_str(), v[0].address.as_deref()), ("INT", "External", Some("%MW11")));
        assert_eq!(v[0].extra.get("ScanGroup").map(String::as_str), Some("PLC"));
        assert!(!v[0].extra.contains_key("Sharing"));
        assert_eq!(v[1].description.as_deref(), Some("marcha"));
        assert_eq!(v[3].extra.get("InitialValue").map(String::as_str), Some("0"));
        assert_eq!(v[5].extra.get("Members").map(String::as_str), Some("UserName, Result"));
    }

    #[test]
    fn reads_actions_and_panels() {
        let doc = parse(XML).unwrap();
        let t = targets(&doc)[0];
        let a = global_actions(t);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].trigger, "Conditional - OnDataChange, Ctl.Sec");
        assert_eq!((a[0].description.as_deref(), a[0].interlock.as_deref(), a[0].kind.as_deref()), (Some("Sync"), Some("!Done"), Some("Script, Bit")));
        assert_eq!(a[0].body.as_deref(), Some("Sys.setTime(Ctl.Sec.getIntValue());\nBit(BitOperation=BitSet, DestinationVariable=Done)"));
        let p = panels(t);
        let summary: Vec<(&str, &str, Option<&str>)> = p.iter().map(|p| (p.group.as_str(), p.path.as_str(), p.panel_ref.as_deref())).collect();
        assert_eq!(
            summary,
            [("Base Panels", "Start", Some("BP:\\Start")), ("Base Panels", "Sub\\Two", Some("BP:\\Sub\\Two")), ("Master Panels", "Std", None), ("Popup Windows", "Pop", None)]
        );
        assert_eq!(p[0].actions[0].trigger, "Event - OnOpen");
        assert_eq!(base_panel_refs(t).len(), 2);
        // Popup windows do not have an id: their panels do (<Window><Panels><Panel ID>).
        let all = panel_ids(t);
        let ids: Vec<(&str, &str, &str, &str)> = all.iter().map(|p| (p.group.as_str(), p.path.as_str(), p.id.as_str(), p.window.as_str())).collect();
        assert_eq!(
            ids,
            [
                ("Base Panels", "Start", "P1", ""),
                ("Base Panels", "Sub\\Two", "P2", ""),
                ("Master Panels", "Std", "P1000001", ""),
                ("Popup Windows", "Pop\\Panel1", "P10001", "Pop")
            ]
        );
    }

    #[test]
    fn finds_cross_references() {
        let doc = parse(XML).unwrap();
        let x = cross_references(targets(&doc)[0]);
        let get = |n: &str| x.iter().find(|r| r.variable == n).unwrap().references.clone();
        assert_eq!(get("Ctl.Run"), ["GraphicalPanels › Panel «Start» › Switch «Switch1» › Animation @Variable"]);
        assert_eq!(get("Ctl.Sec"), ["Actions › Action 1 › Script", "Actions › Action 1 › Trigger @TriggerVariable"]);
        assert_eq!(
            get("Done"),
            ["Actions › Action 1 @InterlockVariable", "Actions › Action 1 › Bit @DestinationVariable", "GraphicalPanels › Panel «Start» › Action 1 › Script"]
        );
        assert!(get("Unused").is_empty());
        assert_eq!(
            get("Ctl.Alm"),
            ["GraphicalPanels › Panel «Start» › Switch «Switch1» › Bit @DestinationVariable", "Variables › Variable «Ctl.Alm» › Alarm (1)"],
            "placeholder $Folder$.member and own alarm"
        );
    }

    #[test]
    fn lints_project_scripts() {
        let doc = parse(XML).unwrap();
        let t = targets(&doc)[0];
        let s = scripts(t);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].0, "Actions › Action 1 › Script");
        assert_eq!(s[0].1.as_deref(), Some("GlobalActionScript"));
        let ctx = lint_context(t);
        for (_, _, code) in &s {
            assert!(crate::lint::lint(code, &ctx).is_empty(), "{code}");
        }
        assert!(crate::lint::lint("Auth.UserName.getStringValue();\nSwitch1.write(1);", &ctx).is_empty(), "members and named objects");
        assert_eq!(crate::lint::lint("Ctl.Sex.getIntValue();", &ctx).len(), 1);
    }

    #[test]
    fn selects_targets() {
        let doc = parse(XML).unwrap();
        assert_eq!(select_targets(&doc, Some("hmi1")).unwrap().len(), 1);
        assert!(matches!(select_targets(&doc, Some("X")), Err(VijeoError::TargetNotFound(_))));
        assert_eq!(project_name(&doc).as_deref(), Some("Demo"));
    }

    #[test]
    fn screens_and_their_references() {
        let xml = r#"<Project Name="Demo"><Target ID="T1" Name="HMI1">
  <TargetProperties InitialPanelID="P1"/>
  <GraphicalPanels>
    <BasePanels>
      <Panel Name="Start" ID="P1"><Switch Name="Ir"><WhenPress><Special SpecialFunction="ChangePanel" ChangePanelID="P21"/></WhenPress></Switch>
        <Switch Name="Pop"><WhenPress><PopPanel PopupPanelAction="Open" PopupPanelID="P10001"/></WhenPress></Switch></Panel>
      <PanelFolder Name="Sub"><Panel Name="RFID_1" ID="P21"/></PanelFolder>
    </BasePanels>
    <PopupWindows><Folder Name="F"><Window Name="ComErrorCodes" WindowID="W1"><Panels><Panel Name="Panel1" ID="P10001"><Switch Name="X"><WhenPress><PopPanel PopupPanelAction="Close" PopupPanelID="P10001"/></WhenPress></Switch></Panel></Panels></Window></Folder></PopupWindows>
  </GraphicalPanels></Target></Project>"#;
        let doc = parse(xml).unwrap();
        let t = targets(&doc)[0];
        let s = screens(t);
        let summary: Vec<(bool, &str, u32, Vec<&str>)> = s.iter().map(|s| (s.popup, s.path.as_str(), s.number, s.panel_ids.iter().map(String::as_str).collect())).collect();
        assert_eq!(summary, [(false, "Start", 1, vec!["P1"]), (false, r"Sub\RFID_1", 21, vec!["P21"]), (true, r"F\ComErrorCodes", 1, vec!["P10001"])]);
        assert_eq!(panel_id_references(t, &s[0].panel_ids), ["TargetProperties @InitialPanelID"]);
        let r = panel_id_references(t, &s[1].panel_ids);
        assert_eq!(r.len(), 1);
        assert!(r[0].contains("Switch «Ir»") && r[0].ends_with("@ChangePanelID"), "{r:?}");
        let r = panel_id_references(t, &s[2].panel_ids);
        assert!(r.len() == 1 && r[0].contains("Switch «Pop»"), "{r:?}");
    }
}
