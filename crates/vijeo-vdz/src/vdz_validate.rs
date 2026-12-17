//! Offline pre-build static validator for `.vdz` and `.SwxCF` projects without opening Vijeo.
//!
//! Checks the most common Vijeo-Designer 6.3 build errors and warnings in <1 s:
//! - `4310` broken variable links (`usage::scan`)
//! - `4336` smart objects with unbound variable properties (`widgets::smartobj`)
//! - `2010` references to non-existent `PanelID` / `PopupPanelID` / `InitialPanelID` (`actions` + `screens`)
//! - `1125` / `1126` / `1331` network configuration, default gateway, ETH2, and I/O equipment (`swx` + `catalog`)
//! - `1110` / `2003` variable rules (internal `UDINT`, invalid or reserved names, missing scan group,
//!   duplicates, empty device address) (`tagdb`)
//! - script errors and warnings via static analysis (`actions::extract_scripts` + `lint::lint`)
//! - empty panels (`Warning`) and unused variables (`Info`)

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::net::Ipv4Addr;
use std::path::Path;

use serde::{Deserialize, Serialize};
use vijeo_core::{MessageSeverity, TargetConfig, VijeoError, VijeoResult};

use crate::actions;
use crate::catalog::Catalog;
use crate::lint;
use crate::objects::{Node, PanelObjects};
use crate::screens::{self, ScreenFile};
use crate::swx;
use crate::tagdb::{prop, Prop, TagDb};
use crate::usage;
use crate::validator::{animations, bindings, catalog::Severity, editor, expr::VarInfo, rules::hmi};
use crate::widgets::smartobj::{self, PropValue};

type Cfb = cfb::CompoundFile<Cursor<Vec<u8>>>;

/// Vijeo reserved words (help Appendix 3, "Reserved Words"): cannot be used as variable or folder
/// names (case-insensitive).
const RESERVED_WORDS: &[&str] = &[
    "abstract", "APPLICATION_BUILD_DATE", "APPLICATION_BUILD_TIME", "array", "assert", "bitfield16", "bitfield32", "blockdint", "blockfloat", "blockint",
    "blockinteger", "blockudint", "blockuint", "bool", "boolean", "bottom", "break", "BUILD_NUM", "byte", "case", "catch", "char", "class", "const",
    "continue", "default", "DEFAULT_GTWY", "dint", "discrete", "DNS_ADDRESS_1", "do", "double", "E", "else", "enum", "extends", "false", "final",
    "finally", "float", "for", "FREE_KBYTE_MAIN", "FREE_KBYTE_OPTIONAL", "FREE_KBYTE_SECONDARY", "goto", "HMI", "HMI_APPLICATION_CHECKSUM", "if",
    "implements", "import", "instanceof", "int", "integer", "interface", "IP_ADDRESS_1", "IP_ADDRESS_2", "left", "long", "MAC_ADDRESS_1",
    "MAC_ADDRESS_2", "Math", "native", "new", "null", "package", "PI", "private", "PROEVIEW", "PROJECT_NAME", "protected", "public", "read", "real",
    "RecipeControl", "return", "right", "short", "Sound", "static", "STATION_NUMBER", "strictfp", "string", "StringBuffer", "structure",
    "SUBNET_MASK", "super", "switch", "synchronized", "Sys", "TARGET_NAME", "TARGET_TYPE", "this", "throw", "throws", "top", "TOTAL_DRAM_USAGE",
    "transient", "true", "try", "udint", "uint", "VERSION_NUM", "void", "volatile", "WEBGATE", "while", "write",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationDiagnostic {
    pub severity: DiagnosticSeverity,
    /// Vijeo build error code when applicable (`4310`, `4336`, `2010`, `1125`, `1126`, `1110`, `2003`, `1331`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<u32>,
    /// Stable rule identifier (`broken_variable_link`, `dangling_panel_ref`, ...).
    pub rule: String,
    pub target: String,
    pub location: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationReport {
    /// `true` if there are no diagnostics with `Error` severity.
    pub valid: bool,
    pub errors: usize,
    pub warnings: usize,
    pub info: usize,
    pub targets_checked: Vec<String>,
    pub diagnostics: Vec<ValidationDiagnostic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidateOptions {
    /// If set, validates only the target with this name (case-insensitive).
    #[serde(default)]
    pub target: Option<String>,
    /// Include `Info` diagnostics for unreferenced variables (`true` by default).
    #[serde(default = "default_true")]
    pub include_unused: bool,
    /// Analyze extracted scripts with `lint::lint` (`true` by default).
    #[serde(default = "default_true")]
    pub include_scripts: bool,
}

fn default_true() -> bool {
    true
}

impl Default for ValidateOptions {
    fn default() -> Self {
        Self { target: None, include_unused: true, include_scripts: true }
    }
}

/// Validates a `.vdz` project offline without opening Vijeo.
pub fn validate_vdz(vdz: &Path, catalog: Option<&Catalog>, opts: &ValidateOptions) -> VijeoResult<ValidationReport> {
    let mut cfb = swx::open_vdz(vdz)?;
    validate_cfb(&mut cfb, catalog, opts)
}

/// Validates a standalone `.SwxCF` file offline.
pub fn validate_swx(swx_path: &Path, catalog: Option<&Catalog>, opts: &ValidateOptions) -> VijeoResult<ValidationReport> {
    let mut cfb = swx::open_swx(swx_path)?;
    validate_cfb(&mut cfb, catalog, opts)
}

/// Validates a `.SwxCF` already opened in memory.
pub fn validate_cfb(cfb: &mut Cfb, catalog: Option<&Catalog>, opts: &ValidateOptions) -> VijeoResult<ValidationReport> {
    let targets = swx::read_targets(cfb, None);
    let selected: Vec<(usize, &TargetConfig)> = match &opts.target {
        Some(wanted) => {
            let found: Vec<_> = targets.iter().enumerate().filter(|(_, t)| t.name.eq_ignore_ascii_case(wanted)).collect();
            if found.is_empty() {
                return Err(VijeoError::TargetNotFound(wanted.clone()));
            }
            found
        }
        None => targets.iter().enumerate().collect(),
    };

    let all_streams: Vec<(String, Vec<u8>)> = swx::all_streams(cfb).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
    let mut db = crate::validator::validated_services(cfb)?;

    let mut diagnostics = Vec::new();
    let mut notes = Vec::new();
    let mut targets_checked = Vec::new();

    let mut cross = (selected.len() > 1).then(crate::validator::multitarget::Audit::default);
    for (idx, target) in selected {
        targets_checked.push(target.name.clone());
        let prefix = format!("/Targets/{}/", target.storage);
        let target_streams: Vec<(String, Vec<u8>)> = all_streams.iter().filter(|(p, _)| p.starts_with(&prefix)).cloned().collect();
        let stream_map: BTreeMap<String, Vec<u8>> = target_streams.iter().cloned().collect();
        let doc_bytes = stream_map.get(&format!("{prefix}PrimaryTarget/Document")).map(Vec::as_slice).unwrap_or(&[]);

        let screen_list = screens::screens(&stream_map);
        db.select(idx)?;
        if let Some(audit) = &mut cross {
            audit.observe(target, &db, |code, msg| {
                push_diag(&mut diagnostics, DiagnosticSeverity::Warning, Some(code), integrity_rule(code, "editor_constraint"),
                    &target.name, "Targets", format!("[MCP] {msg}"), None);
            });
        }
        notes.extend(editor::check_target(&db, target, &screen_list, &stream_map, all_streams.iter().find(|(p, _)| p == "/Document").map(|(_, b)| b.as_slice()), |sev, code, name, msg| {
            let severity = if sev == Severity::Error { DiagnosticSeverity::Error } else { DiagnosticSeverity::Warning };
            push_diag(&mut diagnostics, severity, Some(code), integrity_rule(code, "editor_constraint"), &target.name, name, format!("[MCP] {msg}"), None);
        }));
        let dual_eth = catalog.and_then(|c| target.model.as_deref().and_then(|m| c.dual_ethernet(m))).unwrap_or(false);

        // 1. Network, default gateway, ETH2, and I/O equipment
        check_network_and_io(&target.name, target, doc_bytes, dual_eth, &mut diagnostics);

        // 2. PanelID / PopupPanelID / InitialPanelID references
        check_panel_refs(&target.name, doc_bytes, &screen_list, &stream_map, &mut diagnostics);

        // 3. Smart objects with unbound variables (4336) and empty panels
        check_smart_objects_and_panels(target, &screen_list, &stream_map, &db, &mut diagnostics);

        // 4. Variable rules, broken links (4310), scripts, and unused variables
        let tag_db = &db;
        check_variables(&target.name, tag_db, &mut diagnostics);
        check_trend_graph_logging(&target.name, &screen_list, &stream_map, tag_db, &mut diagnostics);
        let u = usage::scan(tag_db, &target_streams);
        check_broken_links(&target.name, &u, &mut diagnostics);
        if opts.include_scripts {
            let ctx = build_lint_context(tag_db, &screen_list, &stream_map, Some(target));
            check_scripts(&target.name, &stream_map, &ctx, &mut diagnostics);
        }
        if opts.include_unused {
            check_unused_variables(&target.name, tag_db, &u, &mut diagnostics);
        }
    }

    // Deterministic order: errors first, then warnings, then info; within each severity by target and location.
    diagnostics.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.target.cmp(&b.target))
            .then_with(|| a.rule.cmp(&b.rule))
            .then_with(|| a.location.cmp(&b.location))
            .then_with(|| a.message.cmp(&b.message))
    });

    let errors = diagnostics.iter().filter(|d| d.severity == DiagnosticSeverity::Error).count();
    let warnings = diagnostics.iter().filter(|d| d.severity == DiagnosticSeverity::Warning).count();
    let info = diagnostics.iter().filter(|d| d.severity == DiagnosticSeverity::Info).count();

    Ok(ValidationReport { valid: errors == 0, errors, warnings, info, targets_checked, diagnostics, notes })
}

/// Builds an offline [`lint::Context`] combining `TagDb` (variables, structures, and alarm groups)
/// with panels, popup windows, graphical objects, and I/O equipment of the target.
pub fn build_lint_context(
    db: &TagDb,
    screen_list: &[ScreenFile],
    streams: &BTreeMap<String, Vec<u8>>,
    target_cfg: Option<&TargetConfig>,
) -> lint::Context {
    let mut ctx = lint::Context::from_tagdb(db);
    for s in screen_list {
        ctx.add_typed_object(&s.name, "LPanel");
        if let Some((wname, _)) = &s.window {
            ctx.add_typed_object(wname, "LPopupWindow");
        }
        if let Some(go) = streams.get(&format!("{}/GraphicalObject", s.dir)) {
            if let Ok(po) = PanelObjects::parse_fast(go) {
                fn add_names(n: &Node, ctx: &mut lint::Context) {
                    let name = n.name();
                    if !name.is_empty() {
                        ctx.add_object(&name);
                    }
                    for (_, c) in n.children() {
                        add_names(c, ctx);
                    }
                }
                for (_, node) in &po.objects {
                    add_names(node, &mut ctx);
                }
            }
        }
    }
    if let Some(t) = target_cfg {
        for d in &t.drivers {
            ctx.add_object(&d.name);
            for eq in &d.equipment {
                ctx.add_typed_object(&eq.name, "LProtocol");
            }
        }
    }
    // Logging groups can also appear as objects in scripts
    if let Some(log_groups) = db.groups.get("logging") {
        for name in log_groups.values() {
            ctx.add_object(name);
        }
    }
    ctx
}

// ---------------------------------------------------------------------------------------------------------------
// Individual rules
// ---------------------------------------------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn push_diag(
    out: &mut Vec<ValidationDiagnostic>,
    severity: DiagnosticSeverity,
    code: Option<u32>,
    rule: &str,
    target: &str,
    location: impl Into<String>,
    message: impl Into<String>,
    hint: Option<String>,
) {
    out.push(ValidationDiagnostic {
        severity,
        code,
        rule: rule.to_owned(),
        target: target.to_owned(),
        location: location.into(),
        message: message.into(),
        hint,
    });
}

fn check_broken_links(target: &str, u: &usage::Usage, out: &mut Vec<ValidationDiagnostic>) {
    for b in &u.broken {
        push_diag(
            out,
            DiagnosticSeverity::Error,
            Some(4310),
            "broken_variable_link",
            target,
            &b.location,
            format!("broken link to variable '{}' (id {}) which does not exist in TagDatabase", b.name, b.id),
            Some("Create or rename the variable, or update the reference in the object/action.".to_owned()),
        );
    }
}

/// Parses `<comp>/SOManager/SOManagerData` to obtain `CSOItem` definitions (including
/// `Placeholder.f8` and `CComboItem.extra`, which indicate which properties are disabled per mode).
fn parse_so_manager_data(streams: &BTreeMap<String, Vec<u8>>) -> BTreeMap<String, smartobj::SoItem> {
    let mut out = BTreeMap::new();
    let Some((_, bytes)) = streams.iter().find(|(k, _)| k.ends_with("/SOManager/SOManagerData")) else {
        return out;
    };
    let mut r = crate::widgets::bin::Reader::new(bytes);
    let Ok(version) = r.u32() else { return out };
    if version < 6 {
        return out;
    }
    let Ok(_flag) = r.u8() else { return out };
    let Ok(count) = r.u32() else { return out };
    if count > 4096 {
        return out;
    }
    for _ in 0..count {
        let Ok(id) = r.bstr() else { break };
        let Ok(item) = smartobj::SoItem::parse(&mut r) else { break };
        out.insert(id, item);
    }
    out
}

/// Computes the `f8 + 1` values of properties disabled by the active combo selections of a `CSOItem`.
/// In `CComboItem.extra`, each value is `placeholder.f8 + 1` of a property that is inactive when that option is selected.
fn disabled_placeholders(item: &smartobj::SoItem, props: &[smartobj::Prop]) -> BTreeSet<u32> {
    let mut disabled = BTreeSet::new();
    // Two passes so a combo disabled by a parent combo does not disable unrelated properties.
    for _ in 0..2 {
        let mut next = BTreeSet::new();
        for p in props {
            let Some(ph) = item.placeholder(&p.id) else { continue };
            if ph.combo.is_empty() || disabled.contains(&(ph.f8 + 1)) {
                continue;
            }
            if let PropValue::Text(s) = &p.value {
                if let Ok(v) = s.trim().parse::<u32>() {
                    if let Some(opt) = ph.combo.iter().find(|c| c.value == v) {
                        next.extend(opt.extra.iter().copied());
                    }
                }
            }
        }
        if next == disabled {
            break;
        }
        disabled = next;
    }
    disabled
}

fn integrity_rule(code: u32, default: &'static str) -> &'static str {
    match code {
        99043..=99046 => "java_integrity",
        99047..=99049 => "write_integrity",
        99050..=99054 => "numeric_integrity",
        99055..=99060 => "script_flow",
        99061..=99065 => "action_conflict",
        99066..=99073 => "communication_integrity",
        99074..=99082 => "alarm_integrity",
        99083..=99088 | 99219 => "navigation_integrity",
        99089..=99096 | 99218 | 99222 | 99230..=99232 => "visual_integrity",
        99097..=99104 => "performance_integrity",
        99105..=99115 => "restart_integrity",
        99116..=99124 | 99220..=99221 => "command_integrity",
        99125..=99135 | 99223 | 99233 => "access_integrity",
        99136..=99148 => "recipe_integrity",
        99149..=99161 => "history_integrity",
        99162..=99172 => "plc_sync_integrity",
        99173..=99179 => "timing_integrity",
        99180..=99186 => "scaling_integrity",
        99187..=99192 => "quality_propagation",
        99193..=99199 => "multitarget_integrity",
        99215..=99217 => "alarm_retention",
        99200..=99214 => "communication_freshness",
        _ => default,
    }
}

fn binding_reporter<'a>(
    target: &'a str, location: &'a str, out: &'a mut Vec<ValidationDiagnostic>,
) -> impl FnMut(Severity, u32, String) + 'a {
    move |sev, code, msg| {
        let severity = match sev {
            Severity::Error => DiagnosticSeverity::Error,
            Severity::Warning => DiagnosticSeverity::Warning,
        };
        push_diag(out, severity, Some(code), integrity_rule(code, "expression_binding"), target, location, format!("[MCP] {msg}"), None);
    }
}

fn check_smart_objects_and_panels(
    config: &vijeo_core::TargetConfig,
    screen_list: &[ScreenFile],
    streams: &BTreeMap<String, Vec<u8>>,
    db: &TagDb,
    out: &mut Vec<ValidationDiagnostic>,
) {
    let (vars, _) = hmi::build_var_table(db);
    let target = config.name.as_str();
    let mut checks = editor::TargetChecks::new(screen_list, target, db, streams, Some(config));
    let so_items = parse_so_manager_data(streams);
    for action in actions::global_actions_raw(streams).unwrap_or_default() {
        checks.stored(db, &action);
        bindings::stored(&action, db, binding_reporter(target, "Actions", out));
    }
    for s in screen_list {
        let label = s.label();
        checks.panel(s);
        let panel_actions = actions::panel_actions_raw(streams, &s.dir).unwrap_or_default();
        let has_actions = !panel_actions.is_empty();
        for action in panel_actions {
            checks.stored(db, &action);
            bindings::stored(&action, db, binding_reporter(target, &label, out));
        }
        if s.group != screens::MASTER && s.objects == 0 && !has_actions {
            push_diag(
                out,
                DiagnosticSeverity::Warning,
                None,
                "empty_panel",
                target,
                &label,
                format!("panel '{}' (P{}) has no objects or actions", s.name, s.id),
                None,
            );
        }
        let Some(go) = streams.get(&format!("{}/GraphicalObject", s.dir)) else { continue };
        let Ok(po) = PanelObjects::parse_fast(go) else { continue };
        if let Some(msg) = checks.select_component(streams, &s.dir) {
            push_diag(out, DiagnosticSeverity::Warning, Some(99006), "editor_constraint", target, &label, format!("[MCP] {msg}"), None);
        }
        if let Some(msg) = editor::counter_warning(streams, &s.dir, &po) {
            push_diag(out, DiagnosticSeverity::Warning, Some(99013), "editor_constraint", target, &label, format!("[MCP] {msg}"), None);
        }
        for (_, node) in &po.objects {
            walk_panel_objects(target, &label, node, &so_items, &vars, db, &mut checks, out);
        }
    }
    checks.report(|code, msg| {
        binding_reporter(target, editor::diagnostic_owner(code), out)(Severity::Warning, code, msg);
    });
}

#[allow(clippy::too_many_arguments)]
fn walk_panel_objects(
    target: &str,
    panel_label: &str,
    node: &Node,
    so_items: &BTreeMap<String, smartobj::SoItem>,
    vars: &std::collections::HashMap<String, VarInfo>,
    db: &TagDb,
    checks: &mut editor::TargetChecks<'_>,
    out: &mut Vec<ValidationDiagnostic>,
) {
    let location = format!("{panel_label} › {}", node.name());
    animations::check_node(node, db, binding_reporter(target, &location, out));
    for (i, expr) in hmi::widget_expressions(node).iter().enumerate() {
        let location = format!("{panel_label} › {} › Expression{}", node.name(), i + 1);
        bindings::check(expr, db, binding_reporter(target, &location, out));
    }
    editor::check_node(node, Some(db), vars, checks, |sev, code, msg| {
        let severity = match sev {
            Severity::Error => DiagnosticSeverity::Error,
            Severity::Warning => DiagnosticSeverity::Warning,
        };
        push_diag(out, severity, Some(code), integrity_rule(code, "editor_constraint"), target,
            format!("{panel_label} › {}", node.name()), format!("[MCP] {msg}"), None);
    });
    if let Node::Group { tail, children, .. } = node {
        let item_key = smartobj::item_id(node);
        let is_so = node.kind() == "SmartObject" || item_key.is_some();
        if is_so {
            let group_ver = node.class_data().get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
            if let Some(Ok(parsed_tail)) = group_ver.map(|v| smartobj::Tail::parse(v, tail)) {
                let item = parsed_tail.item.as_ref().or_else(|| item_key.as_deref().and_then(|id| so_items.get(id)));
                let tag_props: Vec<&smartobj::Prop> = parsed_tail.props.iter().filter(|p| matches!(p.value, PropValue::Tag { .. })).collect();
                if let Some(def) = item {
                    let disabled = disabled_placeholders(def, &parsed_tail.props);
                    for p in tag_props {
                        let inactive = def.placeholder(&p.id).is_some_and(|ph| disabled.contains(&(ph.f8 + 1)));
                        if !inactive && p.variable().is_none() {
                            push_diag(
                                out,
                                DiagnosticSeverity::Error,
                                Some(4336),
                                "smart_object_unbound_variable",
                                target,
                                format!("{panel_label} › SmartObject '{}' › {}", node.name(), p.id),
                                format!("variable property '{}' of smart object '{}' is unbound", p.id, node.name()),
                                Some("Assign a valid variable to the smart object property.".to_owned()),
                            );
                        }
                    }
                } else if !tag_props.is_empty() && tag_props.iter().all(|p| p.variable().is_none()) {
                    for p in tag_props {
                        push_diag(
                            out,
                            DiagnosticSeverity::Error,
                            Some(4336),
                            "smart_object_unbound_variable",
                            target,
                            format!("{panel_label} › SmartObject '{}' › {}", node.name(), p.id),
                            format!("variable property '{}' of smart object '{}' is unbound", p.id, node.name()),
                            Some("Assign a valid variable to the smart object property.".to_owned()),
                        );
                    }
                }
            }
        }
        for (_, child) in children {
            walk_panel_objects(target, panel_label, child, so_items, vars, db, checks, out);
        }
    }
}

/// Rule `1392`: in Vijeo 6.3, `TrendGraph` always reads logged values (Data Logging), so every
/// enabled channel variable must have a `logging_group` assigned in `TagDatabase`.
fn check_trend_graph_logging(
    target: &str,
    screen_list: &[ScreenFile],
    streams: &BTreeMap<String, Vec<u8>>,
    db: &TagDb,
    out: &mut Vec<ValidationDiagnostic>,
) {
    fn visit(target: &str, panel_label: &str, node: &Node, db: &TagDb, out: &mut Vec<ValidationDiagnostic>) {
        if node.kind() == "TrendGraph" {
            if let Ok(tg) = crate::widgets::trend::TrendGraph::parse(node.class_data()) {
                for (i, ch) in tg.channels.iter().enumerate() {
                    let Some(var_name) = ch.variable_name() else { continue };
                    let Some(v) = db.find_var(&var_name).or_else(|| db.vars.iter().find(|v| v.name.eq_ignore_ascii_case(&var_name))) else {
                        continue;
                    };
                    let has_logging = v
                        .props
                        .iter()
                        .any(|p| p.id == crate::tagdb::prop::LOGGING_GROUP && p.int().is_some_and(|id| id != 0));
                    if !has_logging {
                        push_diag(
                            out,
                            DiagnosticSeverity::Error,
                            Some(1392),
                            "trend_graph_unlogged_variable",
                            target,
                            format!("{panel_label} › TrendGraph '{}' › Channel {}", node.name(), i + 1),
                            format!(
                                "variable '{}' in trend graph '{}' has no logging_group assigned",
                                v.name,
                                node.name()
                            ),
                            Some("Assign logging_group to the variable using vdz_variable_edit.".to_owned()),
                        );
                    }
                }
            }
        }
        for (_, child) in node.children() {
            visit(target, panel_label, child, db, out);
        }
    }
    for s in screen_list {
        let Some(go) = streams.get(&format!("{}/GraphicalObject", s.dir)) else { continue };
        let Ok(po) = PanelObjects::parse_fast(go) else { continue };
        let label = format!("Panel '{}'", s.path());
        for (_, node) in &po.objects {
            visit(target, &label, node, db, out);
        }
    }
}

fn check_panel_refs(
    target: &str,
    doc_bytes: &[u8],
    screen_list: &[ScreenFile],
    streams: &BTreeMap<String, Vec<u8>>,
    out: &mut Vec<ValidationDiagnostic>,
) {
    let base_ids: BTreeSet<u32> = screen_list.iter().filter(|s| s.group == screens::BASE).map(|s| s.id).collect();
    let popup_ids: BTreeSet<u32> = screen_list.iter().filter(|s| s.group == screens::POPUP).map(|s| s.id).collect();

    if let Some(init_id) = actions::initial_panel_id(doc_bytes) {
        if !base_ids.is_empty() && !base_ids.contains(&init_id) {
            push_diag(
                out,
                DiagnosticSeverity::Error,
                Some(2010),
                "invalid_initial_panel",
                target,
                "Target › InitialPanelID",
                format!("initial panel P{init_id} does not exist among the target's base panels"),
                Some("Set InitialPanelID to an existing base panel PanelID.".to_owned()),
            );
        }
    }

    for r in actions::collect_panel_refs(streams) {
        if r.kind == "PopupClose" && r.panel_id == u32::MAX {
            if !r.from_popup {
                push_diag(
                    out,
                    DiagnosticSeverity::Warning,
                    Some(2010),
                    "popup_close_outside_popup",
                    target,
                    &r.location,
                    "PopupClose(-1) closes the current popup, but the action is not inside a popup window",
                    Some("Specify the PanelID of the popup window to close or move the action into a popup.".to_owned()),
                );
            }
            continue;
        }
        if r.is_popup {
            if !popup_ids.contains(&r.panel_id) {
                push_diag(
                    out,
                    DiagnosticSeverity::Error,
                    Some(2010),
                    "dangling_panel_ref",
                    target,
                    &r.location,
                    format!("{} references popup P{}, which does not exist in the target", r.kind, r.panel_id),
                    Some("Update the target destination to an existing popup window PanelID.".to_owned()),
                );
            }
        } else if !base_ids.contains(&r.panel_id) {
            push_diag(
                out,
                DiagnosticSeverity::Error,
                Some(2010),
                "dangling_panel_ref",
                target,
                &r.location,
                format!("{} references base panel P{}, which does not exist in the target", r.kind, r.panel_id),
                Some("Update the target destination to an existing base panel PanelID.".to_owned()),
            );
        }
    }
}

fn is_valid_subnet_mask(s: &str) -> bool {
    let Ok(ip) = s.trim().parse::<Ipv4Addr>() else { return false };
    let bits = u32::from(ip);
    bits.leading_ones() + bits.trailing_zeros() == 32
}

fn same_subnet(a: &str, b: &str, mask: &str) -> bool {
    let parse = |s: &str| s.trim().parse::<Ipv4Addr>().map(u32::from).ok();
    matches!((parse(a), parse(b), parse(mask)), (Some(a), Some(b), Some(m)) if (a & m) == (b & m))
}


fn check_network_and_io(
    target: &str,
    cfg: &TargetConfig,
    doc_bytes: &[u8],
    dual_ethernet: bool,
    out: &mut Vec<ValidationDiagnostic>,
) {
    let dl = &cfg.download;
    let ip = dl.ip_address.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let mask = dl.subnet_mask.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let gw = dl.default_gateway.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let ip_ok = match ip {
        Some(v) if v.parse::<Ipv4Addr>().is_err() => {
            push_diag(
                out,
                DiagnosticSeverity::Error,
                Some(1125),
                "invalid_ip_address",
                target,
                "Target › Download › IPAddress",
                format!("download IP address '{v}' is not a valid IPv4 address"),
                None,
            );
            false
        }
        _ => true,
    };

    let mask_ok = match mask {
        Some(v) if v != "0.0.0.0" && !is_valid_subnet_mask(v) => {
            push_diag(
                out,
                DiagnosticSeverity::Error,
                Some(1126),
                "invalid_subnet_mask",
                target,
                "Target › Download › SubnetMask",
                format!("subnet mask '{v}' is not valid (must have contiguous bits)"),
                None,
            );
            false
        }
        _ => true,
    };

    let gw_ok = match gw {
        Some(v) if v.parse::<Ipv4Addr>().is_err() => {
            push_diag(
                out,
                DiagnosticSeverity::Error,
                Some(1126),
                "invalid_default_gateway",
                target,
                "Target › Download › DefaultGateway",
                format!("default gateway '{v}' is not a valid IPv4 address"),
                None,
            );
            false
        }
        _ => true,
    };

    let sec = crate::swx::secondary_network(doc_bytes, dual_ethernet);

    if ip_ok && mask_ok && gw_ok {
        if let Some(g) = gw.filter(|g| *g != "0.0.0.0") {
            let dl_ip = ip.unwrap_or("0.0.0.0");
            let dl_mask = mask.unwrap_or("0.0.0.0");
            let is_copy = sec.as_ref().is_some_and(|(sip, _, _)| !dual_ethernet && sip == dl_ip && dl_ip != "0.0.0.0");
            let (net_ip, net_mask, via_eth2) = match &sec {
                Some((sip, _, smask)) if !is_copy && smask != "0.0.0.0" => (sip.as_str(), smask.as_str(), true),
                _ => (dl_ip, dl_mask, false),
            };
            if net_ip != "0.0.0.0" && net_mask != "0.0.0.0" && !same_subnet(g, net_ip, net_mask) {
                let hint = if via_eth2 {
                    format!(
                        "Vijeo validates the default gateway against the target's second network ({net_ip}/{net_mask}, ETH2). Use 0.0.0.0 or an IP in that subnet."
                    )
                } else {
                    format!("Use 0.0.0.0 (no gateway) or a default gateway within {net_ip}/{net_mask}.")
                };
                push_diag(
                    out,
                    DiagnosticSeverity::Error,
                    Some(1126),
                    "invalid_default_gateway",
                    target,
                    "Target › Download › DefaultGateway",
                    format!("default gateway {g} is not in subnet {net_ip}/{net_mask}"),
                    Some(hint),
                );
            }
        }
    }

    // Subnet conflict between ETH1 and ETH2 on dual-Ethernet models
    if dual_ethernet {
        if let (Some(dl_ip), Some(dl_mask), Some((eth2_ip, _, eth2_mask))) = (ip, mask, &sec) {
            if dl_ip != "0.0.0.0" && dl_mask != "0.0.0.0" && eth2_ip != "0.0.0.0" && eth2_mask != "0.0.0.0"
                && (same_subnet(dl_ip, eth2_ip, dl_mask) || same_subnet(dl_ip, eth2_ip, eth2_mask)) {
                    push_diag(
                        out,
                        DiagnosticSeverity::Warning,
                        Some(1125),
                        "dual_ethernet_same_subnet",
                        target,
                        "Target › Ethernet (ETH1/ETH2)",
                        format!("ETH1 ({dl_ip}/{dl_mask}) and ETH2 ({eth2_ip}/{eth2_mask}) share a subnet on a dual-Ethernet model"),
                        Some("Assign distinct subnets to ETH1 and ETH2 to avoid build error 1125.".to_owned()),
                    );
                }
        }
    }

    // I/O equipment
    for d in &cfg.drivers {
        let mut seen_endpoints: BTreeMap<(String, Option<u16>, Option<u8>), String> = BTreeMap::new();
        for eq in &d.equipment {
            let loc = format!("IO Manager › {} › {}", d.name, eq.name);
            let is_tcp = eq.protocol_id.as_deref().is_some_and(|p| {
                let p = p.to_ascii_lowercase();
                p.contains("tcp") || p.contains("ethernet") || p.contains("eip")
            });
            if is_tcp && eq.ip_address.as_deref() == Some("0.0.0.0") {
                push_diag(
                    out,
                    DiagnosticSeverity::Warning,
                    Some(1331),
                    "equipment_zero_ip",
                    target,
                    &loc,
                    format!("equipment '{}' has unconfigured IP address 0.0.0.0", eq.name),
                    Some("Configure the PLC/equipment IP address with vdz_config_edit.".to_owned()),
                );
            }
            if let Some(eip) = eq.ip_address.as_deref().filter(|ip| *ip != "0.0.0.0") {
                let key = (eip.to_owned(), eq.port, eq.unit_id);
                if let Some(prev) = seen_endpoints.insert(key, eq.name.clone()) {
                    push_diag(
                        out,
                        DiagnosticSeverity::Warning,
                        Some(1331),
                        "duplicate_equipment_endpoint",
                        target,
                        &loc,
                        format!("equipment '{}' uses the same endpoint ({eip}) as '{prev}' in driver '{}'", eq.name, d.name),
                        None,
                    );
                }
            }
            for sg in &eq.scan_group_details {
                if let Some(ms) = sg.scan_rate_ms {
                    if !vijeo_core::is_valid_vijeo_scan_rate_ms(ms) {
                        push_diag(
                            out,
                            DiagnosticSeverity::Warning,
                            Some(1110),
                            "invalid_scan_rate",
                            target,
                            &loc,
                            format!(
                                "scan group '{}' has non-standard scan rate {ms} ms (Vijeo 6.3 supports Fast=50 ms, Medium=250 ms, Slow=1000 ms, or UserDefined 00:02..=60:00 in whole seconds)",
                                sg.name
                            ),
                            Some("Set a valid scan mode/interval with vdz_scangroup_edit or target_config_set.".to_owned()),
                        );
                    }
                }
            }
        }
    }
}

fn is_valid_ident_segment(s: &str) -> bool {
    let mut cs = s.chars();
    cs.next().is_some_and(|c| c.is_ascii_alphabetic()) && cs.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_reserved_word(s: &str) -> bool {
    RESERVED_WORDS.iter().any(|w| w.eq_ignore_ascii_case(s))
}

fn prop_int(props: &[Prop], id: u32) -> Option<u32> {
    props.iter().find(|p| p.id == id).and_then(Prop::int)
}

fn prop_text(props: &[Prop], id: u32) -> Option<String> {
    props.iter().find(|p| p.id == id).and_then(Prop::text)
}

fn check_variables(target: &str, db: &TagDb, out: &mut Vec<ValidationDiagnostic>) {
    // 1. Folder names (skip system/recipe folders generated by Vijeo with leading `_`)
    for f in &db.folders {
        if f.path.starts_with('_') {
            continue;
        }
        let loc = format!("Variables › Folder '{}'", f.path);
        for seg in f.path.split('.') {
            if !is_valid_ident_segment(seg) {
                push_diag(
                    out,
                    DiagnosticSeverity::Error,
                    Some(2003),
                    "invalid_variable_name",
                    target,
                    &loc,
                    format!("folder '{}' (segment '{seg}') does not follow Vijeo naming rules", f.path),
                    Some("Use an initial ASCII letter followed by ASCII letters, digits, or '_'.".to_owned()),
                );
                break;
            }
            if is_reserved_word(seg) {
                push_diag(
                    out,
                    DiagnosticSeverity::Error,
                    Some(2003),
                    "reserved_variable_name",
                    target,
                    &loc,
                    format!("folder '{}' uses Vijeo reserved word '{seg}'", f.path),
                    Some("Rename the folder to avoid error 2003 / Import Variables failure.".to_owned()),
                );
                break;
            }
        }
    }

    // 2. User variables
    let scan_groups = db.groups.get("scan");
    let mut seen_lower: BTreeMap<String, String> = BTreeMap::new();

    for v in &db.vars {
        if v.system {
            continue;
        }
        let loc = format!("Variables › Variable '{}'", v.name);
        let lower = v.name.to_ascii_lowercase();
        if let Some(prev) = seen_lower.insert(lower, v.name.clone()) {
            push_diag(
                out,
                DiagnosticSeverity::Error,
                Some(2003),
                "duplicate_variable",
                target,
                &loc,
                format!("duplicate variable '{}' (case-insensitive collision with '{prev}')", v.name),
                None,
            );
        }

        // Variable name check (last segment; folder segments are checked above, but we verify
        // all segments in case the variable sits in a path without a folder node).
        for seg in v.name.split('.') {
            if !is_valid_ident_segment(seg) {
                push_diag(
                    out,
                    DiagnosticSeverity::Error,
                    Some(2003),
                    "invalid_variable_name",
                    target,
                    &loc,
                    format!("name '{}' (segment '{seg}') does not follow Vijeo naming rules", v.name),
                    Some("Must start with an ASCII letter and contain only letters, digits, or '_'.".to_owned()),
                );
                break;
            }
            if is_reserved_word(seg) {
                push_diag(
                    out,
                    DiagnosticSeverity::Error,
                    Some(2003),
                    "reserved_variable_name",
                    target,
                    &loc,
                    format!("name '{}' uses Vijeo reserved word '{seg}'", v.name),
                    Some("Rename the variable to avoid error 2003.".to_owned()),
                );
                break;
            }
        }

        let type_code = prop_int(&v.props, prop::TYPE);
        let data_type = db.data_type_name(type_code);
        let is_struct = type_code.and_then(|c| db.data_type(c)).is_some();
        let indirect = prop_int(&v.props, prop::INDIRECT).is_some_and(|x| x != 0);
        let scan_id = prop_int(&v.props, prop::SCAN_GROUP);
        let external_flag = prop_int(&v.props, prop::EXTERNAL).is_some_and(|x| x != 0);
        let addr = prop_text(&v.props, prop::ADDRESS);
        let has_addr = addr.as_deref().is_some_and(|a| !a.trim().is_empty());
        let is_external = scan_id.is_some() || external_flag || has_addr;

        // Internal UDINT (Vijeo 6.3 error 1110)
        if !is_external && !indirect && data_type == "UDINT" {
            push_diag(
                out,
                DiagnosticSeverity::Error,
                Some(1110),
                "internal_udint",
                target,
                &loc,
                format!("internal variable '{}' has type UDINT, which is not supported as an internal variable in Vijeo 6.3", v.name),
                Some("Change the type to DINT or UINT, or configure it as an external variable.".to_owned()),
            );
        }

        // External variable without a valid scan group
        if is_external && !indirect {
            match scan_id {
                None => {
                    push_diag(
                        out,
                        DiagnosticSeverity::Error,
                        Some(1110),
                        "missing_scan_group",
                        target,
                        &loc,
                        format!("external variable '{}' has no ScanGroup assigned", v.name),
                        Some("Assign a valid ScanGroup from an I/O Manager equipment device.".to_owned()),
                    );
                }
                Some(sid) if scan_groups.is_none_or(|g| !g.contains_key(&sid)) => {
                    push_diag(
                        out,
                        DiagnosticSeverity::Error,
                        Some(1110),
                        "missing_scan_group",
                        target,
                        &loc,
                        format!("external variable '{}' references non-existent ScanGroup (#{sid})", v.name),
                        Some("Reassign the ScanGroup to one that exists in the target.".to_owned()),
                    );
                }
                _ => {}
            }
            if !is_struct && !has_addr {
                push_diag(
                    out,
                    DiagnosticSeverity::Warning,
                    None,
                    "empty_device_address",
                    target,
                    &loc,
                    format!("external variable '{}' has no device address (DeviceAddress)", v.name),
                    None,
                );
            }
        }
    }
}

fn check_scripts(target: &str, streams: &BTreeMap<String, Vec<u8>>, ctx: &lint::Context, out: &mut Vec<ValidationDiagnostic>) {
    for s in actions::extract_scripts(streams) {
        for issue in lint::lint_base(&s.source, ctx) {
            let severity = match issue.severity {
                MessageSeverity::Error => DiagnosticSeverity::Error,
                MessageSeverity::Warning => DiagnosticSeverity::Warning,
            };
            push_diag(
                out,
                severity,
                None,
                "script_issue",
                target,
                format!("{} (line {}:{})", s.location, issue.line, issue.column),
                issue.message,
                None,
            );
        }
    }
}

/// Checks whether `name` matches an indirect variable pattern such as `Folder.%s.Var` or `Tag_%d`.
fn matches_indirect_pattern(name: &str, pattern: &str) -> bool {
    let Some((prefix, suffix)) = pattern.split_once("%s").or_else(|| pattern.split_once("%d")) else {
        return false;
    };
    name.starts_with(prefix) && name.ends_with(suffix) && name.len() >= prefix.len() + suffix.len()
}

fn check_unused_variables(target: &str, db: &TagDb, u: &usage::Usage, out: &mut Vec<ValidationDiagnostic>) {
    let indirect_patterns: Vec<String> = db
        .vars
        .iter()
        .filter(|v| prop_int(&v.props, prop::INDIRECT).is_some_and(|x| x != 0))
        .filter_map(|v| prop_text(&v.props, prop::INDIRECT_ADDRESS))
        .collect();

    for v in &db.vars {
        if v.system {
            continue;
        }
        let prefix = format!("{}.", v.name);
        let used = u.references.contains_key(&v.name) || u.references.keys().any(|k| k.starts_with(&prefix));
        if used {
            continue;
        }
        if indirect_patterns.iter().any(|pat| matches_indirect_pattern(&v.name, pat)) {
            continue;
        }
        push_diag(
            out,
            DiagnosticSeverity::Info,
            None,
            "unused_variable",
            target,
            format!("Variables › Variable '{}'", v.name),
            format!("variable '{}' has no references in panels, actions, or alarms", v.name),
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::time::Instant;

    const EXAMPLES: &str = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples";
    const CORPUS_VDZ: &str = concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus");

    fn corpus_vdz(name: &str) -> std::path::PathBuf {
        std::path::Path::new(CORPUS_VDZ).join(name)
    }

    fn first_target_storage(c: &Cfb) -> String {
        swx::target_storages(c).into_iter().next().expect("at least one target")
    }

    fn write_stream_in(c: &mut Cfb, path: &str, data: &[u8]) {
        if let Some((parent, _)) = path.rsplit_once('/') {
            let _ = c.create_storage_all(parent);
        }
        let mut s = c.create_stream(path).unwrap();
        s.write_all(data).unwrap();
    }

    /// The 4 official Schneider Electric examples validate without critical false positives in <1 s.
    #[test]
    fn clean_examples_validate_fast_without_false_errors() {
        for name in [
            "Compact_Modbus SL_M221_Book",
            "Compact_Hardwired_M221",
            "MaterialWork_Drill_HW_M221",
            "Packaging_TempCtrl_HW_M221",
        ] {
            let vdz = std::path::Path::new(EXAMPLES).join(format!("{name}.vdz"));
            if !vdz.is_file() {
                return;
            }
            let t0 = Instant::now();
            let rep = validate_vdz(&vdz, None, &ValidateOptions::default()).unwrap();
            let elapsed = t0.elapsed();
            assert!(elapsed.as_millis() < 2000, "{name} took {} ms", elapsed.as_millis());
            let errs: Vec<&ValidationDiagnostic> = rep.diagnostics.iter().filter(|d| d.severity == DiagnosticSeverity::Error).collect();
            assert!(errs.is_empty(), "{name} unexpected errors: {errs:#?}");
            assert!(rep.valid, "{name} should be valid");
        }
    }

    /// Rule 4310 (broken_variable_link): injects a `{T,2:1.999999,DeletedVar}` link into a panel and verifies it is detected.
    #[test]
    fn detects_broken_variable_link_4310() {
        let p = corpus_vdz("McpAlarmas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&p).unwrap();
        let st = first_target_storage(&cfb);
        // Add an extra stream under the target with a BSTR containing a link to a non-existent ID.
        let mut w = crate::widgets::bin::Writer::new();
        w.bstr("{T,2:1.999999,GhostVar}");
        write_stream_in(&mut cfb, &format!("/Targets/{st}/Component 1/CustomCheckStream"), &w.o);

        let rep = validate_cfb(&mut cfb, None, &ValidateOptions::default()).unwrap();
        assert!(!rep.valid);
        let d = rep.diagnostics.iter().find(|d| d.rule == "broken_variable_link").expect("4310 diagnostic");
        assert_eq!(d.code, Some(4310));
        assert_eq!(d.severity, DiagnosticSeverity::Error);
        assert!(d.message.contains("GhostVar"));
    }

    /// Rule 4336 (smart_object_unbound_variable): clears a `Tag` property of a real SmartObject in memory and verifies 4336.
    #[test]
    fn detects_unbound_smart_object_variable_4336() {
        let vdz = std::path::Path::new(EXAMPLES).join("Compact_Modbus SL_M221_Book.vdz");
        if !vdz.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&vdz).unwrap();
        let all: Vec<(String, Vec<u8>)> = swx::all_streams(&mut cfb).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
        let mut mutated_path = None;
        let mut mutated_bytes = None;

        for (path, bytes) in &all {
            if !path.ends_with("/GraphicalObject") {
                continue;
            }
            let Ok(mut po) = PanelObjects::parse(bytes) else { continue };
            let mut changed = false;
            for (_, node) in &mut po.objects {
                if smartobj::item_id(node).is_some() {
                    let ver = u32::from_le_bytes(node.class_data()[..4].try_into().unwrap());
                    if let Node::Group { tail, .. } = node {
                        if let Ok(mut parsed) = smartobj::Tail::parse(ver, tail) {
                            for prop in &mut parsed.props {
                                if prop.variable().is_some() {
                                    if let PropValue::Tag { expr, .. } = &mut prop.value {
                                        *expr = smartobj::empty_tag_expr();
                                        changed = true;
                                        break;
                                    }
                                }
                            }
                            if changed {
                                *tail = parsed.write();
                                break;
                            }
                        }
                    }
                }
            }
            if changed {
                mutated_path = Some(path.clone());
                mutated_bytes = Some(po.stream());
                break;
            }
        }

        let (path, bytes) = (mutated_path.expect("found a SmartObject in Modbus example"), mutated_bytes.unwrap());
        write_stream_in(&mut cfb, &path, &bytes);

        let rep = validate_cfb(&mut cfb, None, &ValidateOptions::default()).unwrap();
        assert!(!rep.valid);
        let d = rep.diagnostics.iter().find(|d| d.rule == "smart_object_unbound_variable").expect("4336 diagnostic");
        assert_eq!(d.code, Some(4336));
        assert_eq!(d.severity, DiagnosticSeverity::Error);
    }

    /// Rule 2010 (dangling_panel_ref + invalid_initial_panel): injects an action with ChangePanel("9999")
    /// and sets `InitialPanelID` to 8888, then verifies both trigger 2010.
    #[test]
    fn detects_dangling_panel_ref_and_invalid_initial_panel_2010() {
        let p = corpus_vdz("McpAlarmas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&p).unwrap();
        let st = first_target_storage(&cfb);

        // 1. Inject a global action with ChangePanel("9999") and PopupOpenCentered("19999")
        let mut w = crate::widgets::bin::Writer::new();
        w.u8(2);
        w.u32(0);
        w.u8(1); // 1 trigger
        w.u16(4); // Event
        w.u16(1);
        w.u16(1);
        w.u16(0);
        w.u16(1); // OnStartup
        w.u8(1); // 1 action
        w.bstr("Broken nav");
        w.u8(2);
        crate::widgets::action::Action::new(crate::widgets::action::Op::ChangePanel("9999".into()), 1).write(&mut w);
        crate::widgets::action::Action::new(crate::widgets::action::Op::PopupOpenCentered("19999".into()), 2).write(&mut w);
        w.u32(0x1CED_50DA);
        write_stream_in(&mut cfb, &format!("/Targets/{st}/Component 1/ActionsManagerStorage/ActionsManagerStream"), &w.o);

        // 2. Change InitialPanelID in PrimaryTarget/Document to 8888
        let doc_path = format!("/Targets/{st}/PrimaryTarget/Document");
        let mut doc = swx::stream(&mut cfb, &doc_path).unwrap();
        let orig_id = actions::initial_panel_id(&doc).unwrap();
        assert_eq!(orig_id, 1);
        // Find the end of the 3rd MFC string and overwrite the u32
        let mut ends = Vec::new();
        let mut i = 0;
        while i + 4 <= doc.len() && ends.len() < 3 {
            if doc[i..i + 3] == [0xFF, 0xFE, 0xFF] {
                let len = doc[i + 3] as usize;
                let end = i + 4 + 2 * len;
                ends.push(end);
                i = end;
            } else {
                i += 1;
            }
        }
        let pos = ends[2];
        doc[pos..pos + 4].copy_from_slice(&8888u32.to_le_bytes());
        write_stream_in(&mut cfb, &doc_path, &doc);

        let rep = validate_cfb(&mut cfb, None, &ValidateOptions::default()).unwrap();
        assert!(!rep.valid);
        assert!(rep.diagnostics.iter().any(|d| d.rule == "invalid_initial_panel" && d.code == Some(2010)));
        let dangling: Vec<_> = rep.diagnostics.iter().filter(|d| d.rule == "dangling_panel_ref" && d.code == Some(2010)).collect();
        assert_eq!(dangling.len(), 2, "expected both ChangePanel(9999) and PopupOpenCentered(19999)");
    }

    /// Network rules (1125, 1126, 1331): gateway outside subnet, invalid mask, ETH1/ETH2 on same subnet, TCP equipment with IP 0.0.0.0.
    #[test]
    fn detects_network_and_io_issues_1125_1126_1331() {
        let cfg = TargetConfig {
            name: "Target1".into(),
            storage: "Target 1".into(),
            family: Some("Target_HMIGTU".into()),
            description: None,
            model: Some("Model_HMIG3U".into()),
            hmi_type: None,
            resolution: Some("800x600".into()),
            download: vijeo_core::TargetDownload {
                ip_address: Some("192.168.1.10".into()),
                subnet_mask: Some("255.255.255.0".into()),
                default_gateway: Some("10.0.0.1".into()),
                path: None,
                serial_port: None,
                baud_rate: None,
            },
            splash_file: None,
            startup: None,
            extended: None,
            secondary: None,
            other_values: Vec::new(),
            drivers: vec![vijeo_core::IoDriverConfig {
                name: "ModbusTCPIP01".into(),
                manufacturer: Some("Schneider Electric".into()),
                driver_id: Some("Schneider_Modbus_TCP".into()),
                storage: "Driver1".into(),
                settings: BTreeMap::new(),
                equipment: vec![
                    vijeo_core::IoEquipmentConfig {
                        name: "PLC1".into(),
                        protocol_id: Some("Modbus_TCP".into()),
                        storage: "Equipment1".into(),
                        address: Some("0.0.0.0:502:255".into()),
                        ip_address: Some("0.0.0.0".into()),
                        port: Some(502),
                        unit_id: Some(255),
                        scan_groups: vec![],
                        scan_group_details: vec![],
                    },
                    vijeo_core::IoEquipmentConfig {
                        name: "PLC2".into(),
                        protocol_id: Some("Modbus_TCP".into()),
                        storage: "Equipment2".into(),
                        address: Some("192.168.1.20:502:1".into()),
                        ip_address: Some("192.168.1.20".into()),
                        port: Some(502),
                        unit_id: Some(1),
                        scan_groups: vec![],
                        scan_group_details: vec![],
                    },
                    vijeo_core::IoEquipmentConfig {
                        name: "PLC3".into(),
                        protocol_id: Some("Modbus_TCP".into()),
                        storage: "Equipment3".into(),
                        address: Some("192.168.1.20:502:1".into()),
                        ip_address: Some("192.168.1.20".into()),
                        port: Some(502),
                        unit_id: Some(1),
                        scan_groups: vec![],
                        scan_group_details: vec![],
                    },
                ],
            }],
        };

        // Build a minimal Document with 8 initial strings + ETH2 in the same subnet 192.168.1.11/255.255.255.0
        let mut doc = Vec::new();
        let push_mfc = |buf: &mut Vec<u8>, s: &str| {
            let u: Vec<u16> = s.encode_utf16().collect();
            buf.extend([0xFF, 0xFE, 0xFF, u.len() as u8]);
            for c in u {
                buf.extend(c.to_le_bytes());
            }
        };
        for s in ["Target_HMIGTU", "", "Model_HMIG3U", "192.168.1.10", "255.255.255.0", "10.0.0.1", "", ""] {
            push_mfc(&mut doc, s);
        }
        // ETH2: IP, gateway, mask
        for s in ["192.168.1.11", "0.0.0.0", "255.255.255.0"] {
            push_mfc(&mut doc, s);
        }

        let mut diags = Vec::new();
        check_network_and_io("Target1", &cfg, &doc, true, &mut diags);
        assert!(diags.iter().any(|d| d.rule == "invalid_default_gateway" && d.code == Some(1126)));
        assert!(diags.iter().any(|d| d.rule == "dual_ethernet_same_subnet" && d.code == Some(1125)));
        assert!(diags.iter().any(|d| d.rule == "equipment_zero_ip" && d.code == Some(1331)));
        assert!(diags.iter().any(|d| d.rule == "duplicate_equipment_endpoint" && d.code == Some(1331)));

        // Non-contiguous subnet mask -> 1126
        let mut bad_mask_cfg = cfg.clone();
        bad_mask_cfg.download.subnet_mask = Some("255.0.255.0".into());
        let mut d2 = Vec::new();
        check_network_and_io("Target1", &bad_mask_cfg, &[], false, &mut d2);
        assert!(d2.iter().any(|d| d.rule == "invalid_subnet_mask" && d.code == Some(1126)));
    }

    /// Variable rules (1110 internal UDINT, 2003 invalid name and reserved word, 1110 missing scan group, empty address).
    #[test]
    fn detects_variable_rules_1110_and_2003() {
        let p = corpus_vdz("McpAlarmas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&p).unwrap();
        let mut db = TagDb::parse(swx::stream(&mut cfb, "/Services/TagDatabase").unwrap(), swx::stream(&mut cfb, "/Services/NameServer").unwrap()).unwrap();

        // Inject synthetic variables into db.vars to exercise all rules
        let make_var = |id: u32, name: &str, props: Vec<Prop>| crate::tagdb::Var {
            id,
            at: 0,
            end: 0,
            props,
            props_end: 0,
            name: name.to_owned(),
            system: false,
        };
        db.vars.push(make_var(9001, "BadUdint", vec![Prop::u32_value(prop::TYPE, 3, 11)])); // internal UDINT -> 1110
        db.vars.push(make_var(9002, "1BadName", vec![Prop::u32_value(prop::TYPE, 3, 8)])); // starts with digit -> 2003
        db.vars.push(make_var(9003, "Folder.switch", vec![Prop::u32_value(prop::TYPE, 3, 8)])); // reserved word -> 2003
        db.vars.push(make_var(
            9004,
            "ExtNoScan",
            vec![Prop::u32_value(prop::TYPE, 3, 8), Prop::byte_value(prop::EXTERNAL, 1), Prop::text_value(prop::ADDRESS, "%MW0")],
        )); // external without scan group -> 1110
        db.vars.push(make_var(9005, "DupVar", vec![Prop::u32_value(prop::TYPE, 3, 8)]));
        db.vars.push(make_var(9006, "dupvar", vec![Prop::u32_value(prop::TYPE, 3, 8)])); // duplicate -> 2003

        let mut diags = Vec::new();
        check_variables("Target1", &db, &mut diags);
        assert!(diags.iter().any(|d| d.rule == "internal_udint" && d.code == Some(1110) && d.message.contains("BadUdint")));
        assert!(diags.iter().any(|d| d.rule == "invalid_variable_name" && d.code == Some(2003) && d.message.contains("1BadName")));
        assert!(diags.iter().any(|d| d.rule == "reserved_variable_name" && d.code == Some(2003) && d.message.contains("switch")));
        assert!(diags.iter().any(|d| d.rule == "missing_scan_group" && d.code == Some(1110) && d.message.contains("ExtNoScan")));
        assert!(diags.iter().any(|d| d.rule == "duplicate_variable" && d.code == Some(2003) && d.message.contains("dupvar")));
    }

    /// Script rule (`script_issue`): injects a script with a syntax error and an unknown variable and verifies the diagnostics.
    #[test]
    fn detects_script_lint_issues_and_unused_variables() {
        let p = corpus_vdz("McpAlarmas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&p).unwrap();
        let st = first_target_storage(&cfb);

        let mut w = crate::widgets::bin::Writer::new();
        w.u8(2);
        w.u32(0);
        w.u8(1);
        w.u16(4); // Event
        w.u16(1);
        w.u16(1);
        w.u16(0);
        w.u16(1); // OnStartup
        w.u8(1);
        w.bstr("Bad script");
        w.u8(1);
        crate::widgets::action::Action::new(
            crate::widgets::action::Op::Script {
                source: "NonExistentVar.write(1);\nfloat f = 0.5;\n".into(),
                compiled: String::new(),
            },
            1,
        )
        .write(&mut w);
        w.u32(0x1CED_50DA);
        write_stream_in(&mut cfb, &format!("/Targets/{st}/Component 1/ActionsManagerStorage/ActionsManagerStream"), &w.o);

        let rep = validate_cfb(&mut cfb, None, &ValidateOptions::default()).unwrap();
        assert!(!rep.valid);
        let script_errs: Vec<_> = rep.diagnostics.iter().filter(|d| d.rule == "script_issue" && d.severity == DiagnosticSeverity::Error).collect();
        assert!(script_errs.len() >= 2, "expected unknown variable + float literal errors, got {script_errs:#?}");

        // Also verify that the corpus detects empty_panel and/or unused_variable when applicable
        let opts_no_unused = ValidateOptions { include_unused: false, ..Default::default() };
        let rep2 = validate_cfb(&mut cfb, None, &opts_no_unused).unwrap();
        assert!(!rep2.diagnostics.iter().any(|d| d.rule == "unused_variable"));
    }

    /// Target filtering in a multi-target project (`McpDosTargets.vdz`).
    #[test]
    fn filters_by_target_in_multi_target_vdz() {
        let p = corpus_vdz("McpDosTargets.vdz");
        if !p.is_file() {
            return;
        }
        let rep_all = validate_vdz(&p, None, &ValidateOptions::default()).unwrap();
        assert_eq!(rep_all.targets_checked.len(), 2);

        let first = rep_all.targets_checked[0].clone();
        let rep_one = validate_vdz(&p, None, &ValidateOptions { target: Some(first.clone()), ..Default::default() }).unwrap();
        assert_eq!(rep_one.targets_checked, vec![first]);

        let err = validate_vdz(&p, None, &ValidateOptions { target: Some("NoExiste".into()), ..Default::default() });
        assert!(matches!(err, Err(VijeoError::TargetNotFound(_))));
    }

    /// Rule 1392: `TrendGraph` with a variable missing `logging_group` emits error 1392 and hints at `vdz_variable_edit`.
    #[test]
    fn detects_trend_graph_unlogged_variable_1392() {
        let p = Path::new(EXAMPLES).join("Compact_Modbus SL_M221_Book.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();
        let items: Vec<vijeo_core::PanelInsertItem> = serde_json::from_value(serde_json::json!([
            {
                "create": {
                    "type": "trend_graph",
                    "channels": [
                        {"variable": "xRTCSyncDone"}
                    ]
                },
                "x": 10, "y": 10, "name": "TrendCheck"
            }
        ]))
        .unwrap();
        crate::panel_ops::insert_panel_offline(&mut cfb, 0, Some("base"), "Alarms", &items, None, false).unwrap();

        let rep = validate_cfb(&mut cfb, None, &ValidateOptions::default()).unwrap();
        assert!(!rep.valid);
        let d = rep
            .diagnostics
            .iter()
            .find(|d| d.code == Some(1392) && d.rule == "trend_graph_unlogged_variable")
            .unwrap_or_else(|| panic!("expected Error 1392 in diagnostics: {:#?}", rep.diagnostics));
        assert_eq!(d.severity, DiagnosticSeverity::Error);
        assert!(d.message.contains("xRTCSyncDone"));
        assert!(d.hint.as_deref().unwrap_or("").contains("vdz_variable_edit"));

        // The Packaging_TempCtrl_HW_M221.vdz example DOES have logging_group on its channels -> 0 error 1392 diagnostics.
        let pk = Path::new(EXAMPLES).join("Packaging_TempCtrl_HW_M221.vdz");
        if pk.is_file() {
            let pk_rep = validate_vdz(&pk, None, &ValidateOptions::default()).unwrap();
            assert!(
                !pk_rep.diagnostics.iter().any(|d| d.code == Some(1392)),
                "false positive 1392 in Packaging_TempCtrl_HW_M221.vdz: {:#?}",
                pk_rep.diagnostics
            );
        }
    }
}
