//! Fast offline (`<100ms`) static analysis engines built on top of the 100%-parity validator:
//! 1. [`audit_unused`] — unused variables, panels, popups, and compact variable cross-references.
//! 2. [`check_target_migration`] — what-if hardware model migration impact (capabilities + diagnostic diff).
//! 3. [`check_variable_type_impact`] — what-if variable data-type change impact across all expressions & rules.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Cursor;
use std::path::Path;

use serde::{Deserialize, Serialize};
use vijeo_core::{ModelFilter, TargetConfig, VijeoError, VijeoResult};

use crate::actions;
use crate::catalog::Catalog;
use crate::objects::{Node, PanelObjects};
use crate::screens::{self, ScreenFile};
use crate::subsystems;
use crate::swx;
use crate::tagdb::TagDb;
use crate::usage;
use crate::validator::catalog::{RawDiagnostic, Severity};
use crate::validator::expr::{
    extract_identifiers, validate_expression_with_options, ExprOptions, ExprType,
};
use crate::validator::rules;
use crate::validator::rules::hmi::{build_var_table, HmiCapabilities};
use crate::widgets::bin::Reader;
use crate::widgets::expr::{Expr, EXPR_MAGIC};

type Cfb = cfb::CompoundFile<Cursor<Vec<u8>>>;

// ============================================================================
// Report Structs
// ============================================================================

/// Result of [`audit_unused`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnusedAuditReport {
    pub unused_variables: Vec<String>,
    pub unused_panels: Vec<String>,
    pub unused_popups: Vec<String>,
    pub total_variables: usize,
    pub referenced_variables: usize,
    /// Variable name -> sorted list of locations where it is referenced.
    pub cross_references: BTreeMap<String, Vec<String>>,
}

/// Result of [`check_target_migration`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetMigrationReport {
    pub current_model: String,
    pub new_model: String,
    pub capability_changes: Vec<String>,
    pub before_errors: usize,
    pub before_warnings: usize,
    pub after_errors: usize,
    pub after_warnings: usize,
    pub new_diagnostics: Vec<String>,
    pub resolved_diagnostics: Vec<String>,
}

/// Result of [`check_variable_type_impact`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariableTypeImpactReport {
    pub variable: String,
    pub old_type: String,
    pub new_type: String,
    pub new_diagnostics: Vec<String>,
    pub resolved_diagnostics: Vec<String>,
    pub affected_locations: Vec<String>,
}

// ============================================================================
// 1. Unused Variables, Panels & Popups Audit
// ============================================================================

/// Walks TagDB variables, panels, popups, widgets (`CExpression`), actions, animations,
/// alarms, recipes, data logging, and user scripts to find unused items and build a
/// compact cross-reference map.
pub fn audit_unused(path: &Path, target: Option<&str>) -> VijeoResult<UnusedAuditReport> {
    let mut cfb = open_project(path)?;
    let targets = swx::read_targets(&mut cfb, None);
    let selected = select_targets(targets, target)?;

    let all_streams: Vec<(String, Vec<u8>)> = swx::all_streams(&mut cfb)
        .into_iter()
        .map(|(p, b)| (p.replace('\\', "/"), b))
        .collect();
    let tagdb_bytes = swx::stream(&mut cfb, "/Services/TagDatabase");
    let ns_bytes = swx::stream(&mut cfb, "/Services/NameServer");
    let mut db = match (tagdb_bytes, ns_bytes) {
        (Some(t), Some(ns)) => TagDb::parse(t, ns).ok(),
        _ => None,
    };

    let mut all_user_vars: BTreeSet<String> = BTreeSet::new();
    let mut cross_refs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut unused_panels: Vec<String> = Vec::new();
    let mut unused_popups: Vec<String> = Vec::new();

    let multi_target = selected.len() > 1;

    for (idx, t) in &selected {
        let prefix = format!("/Targets/{}/", t.storage);
        let target_streams: Vec<(String, Vec<u8>)> = all_streams
            .iter()
            .filter(|(p, _)| p.starts_with(&prefix))
            .cloned()
            .collect();
        let stream_map: BTreeMap<String, Vec<u8>> = target_streams.iter().cloned().collect();
        let doc_bytes = stream_map
            .get(&format!("{prefix}PrimaryTarget/Document"))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let screen_list = screens::screens(&stream_map);
        let extracted_scripts = actions::extract_scripts(&stream_map);

        // --- Variable references ---
        if let Some(ref mut tag_db) = db {
            if *idx < tag_db.targets && tag_db.select(*idx).is_ok() {
                let mut known_lower: HashMap<String, String> = HashMap::new();
                for row in tag_db.variables("", true, false) {
                    let key = if multi_target {
                        format!("{}:{}", t.name, row.name)
                    } else {
                        row.name.clone()
                    };
                    all_user_vars.insert(key.clone());
                    known_lower.insert(row.name.to_ascii_lowercase(), key);
                }

                // 1a. Existing binary/link scanner (panels, actions, alarms, recipes, data logging, security, etc.)
                let u = usage::scan(tag_db, &target_streams);
                for (var_name, locs) in u.references {
                    if let Some(key) = known_lower.get(&var_name.to_ascii_lowercase()) {
                        let entry = cross_refs.entry(key.clone()).or_default();
                        for loc in locs {
                            entry.insert(loc);
                        }
                    }
                }

                // 1b. Explicit CExpression blob identifier extraction across every widget
                for s in &screen_list {
                    if let Some(go) = stream_map.get(&format!("{}/GraphicalObject", s.dir)) {
                        if let Ok(po) = PanelObjects::parse_fast(go) {
                            for (_, node) in &po.objects {
                                scan_widget_expr_refs(
                                    &s.name,
                                    node,
                                    &known_lower,
                                    &mut cross_refs,
                                );
                            }
                        }
                    }
                }

                // 1c. User scripts identifier extraction
                for sc in &extracted_scripts {
                    for id in extract_identifiers(&sc.source) {
                        if let Some(key) = resolve_ident_to_var(&id, &known_lower) {
                            cross_refs.entry(key).or_default().insert(sc.location.clone());
                        }
                    }
                }
            }
        }

        // --- Panel & Popup reachability ---
        let mut used_base_ids: BTreeSet<u32> = BTreeSet::new();
        let mut used_popup_ids: BTreeSet<u32> = BTreeSet::new();

        if let Some(init_id) = actions::initial_panel_id(doc_bytes) {
            used_base_ids.insert(init_id);
        }
        for r in actions::collect_panel_refs(&stream_map) {
            if r.is_popup {
                if r.panel_id != u32::MAX {
                    used_popup_ids.insert(r.panel_id);
                }
            } else {
                used_base_ids.insert(r.panel_id);
            }
        }

        // Also treat panels/popups named in user scripts as referenced
        let all_script_text: String = extracted_scripts
            .iter()
            .map(|s| s.source.as_str())
            .collect::<Vec<_>>()
            .join("\n");

        for s in &screen_list {
            let label = if multi_target {
                format!("{}:{}", t.name, s.name)
            } else {
                s.name.clone()
            };
            if s.group == screens::BASE {
                let in_script = !s.name.is_empty() && all_script_text.contains(&s.name);
                if !used_base_ids.contains(&s.id) && !in_script {
                    unused_panels.push(label);
                }
            } else if s.group == screens::POPUP {
                let win_name = s.window.as_ref().map(|(w, _)| w.as_str()).unwrap_or("");
                let in_script = (!s.name.is_empty() && all_script_text.contains(&s.name))
                    || (!win_name.is_empty() && all_script_text.contains(win_name));
                if !used_popup_ids.contains(&s.id) && !in_script {
                    unused_popups.push(label);
                }
            }
        }
    }

    unused_panels.sort();
    unused_popups.sort();

    let total_variables = all_user_vars.len();
    let mut unused_variables = Vec::new();
    for v in &all_user_vars {
        if !cross_refs.contains_key(v) {
            unused_variables.push(v.clone());
        }
    }
    let referenced_variables = total_variables.saturating_sub(unused_variables.len());

    let cross_references = cross_refs
        .into_iter()
        .map(|(k, v)| (k, v.into_iter().collect()))
        .collect();

    Ok(UnusedAuditReport {
        unused_variables,
        unused_panels,
        unused_popups,
        total_variables,
        referenced_variables,
        cross_references,
    })
}

fn scan_widget_expr_refs(
    panel_name: &str,
    node: &Node,
    known_lower: &HashMap<String, String>,
    cross_refs: &mut BTreeMap<String, BTreeSet<String>>,
) {
    let loc = format!("Panel «{panel_name}» › {} «{}»", node.kind(), node.name());
    for expr in scan_cexpressions(&node.own_bytes()) {
        let text = actions::expr_text(&expr);
        for id in extract_identifiers(&text) {
            if let Some(key) = resolve_ident_to_var(&id, known_lower) {
                cross_refs.entry(key).or_default().insert(loc.clone());
            }
        }
    }
    for (_, child) in node.children() {
        scan_widget_expr_refs(panel_name, child, known_lower, cross_refs);
    }
}

fn resolve_ident_to_var(ident: &str, known_lower: &HashMap<String, String>) -> Option<String> {
    let low = ident.to_ascii_lowercase();
    if let Some(k) = known_lower.get(&low) {
        return Some(k.clone());
    }
    // Check prefix for struct member references (e.g. `Motor.Speed` -> `Motor`)
    let mut cut = low.len();
    while let Some(dot) = low[..cut].rfind('.') {
        if let Some(k) = known_lower.get(&low[..dot]) {
            return Some(k.clone());
        }
        cut = dot;
    }
    None
}

// ============================================================================
// 2. Hardware Target Migration Check
// ============================================================================

/// Simulates migrating `target` to `new_model` in memory, compares hardware capabilities
/// (`BacklightColor`, `DualEthernet`, `Resolution`), and diffs offline validation diagnostics
/// before vs. after migration.
pub fn check_target_migration(
    path: &Path,
    target: &str,
    new_model: &str,
    models_dir: Option<&Path>,
) -> VijeoResult<TargetMigrationReport> {
    let mut cfb = open_project(path)?;
    let targets = swx::read_targets(&mut cfb, None);
    let selected = select_targets(targets, Some(target))?;
    let (idx, orig_target) = selected.into_iter().next().unwrap();

    let catalog = load_catalog_best_effort(models_dir);
    let current_model = orig_target
        .model
        .clone()
        .unwrap_or_else(|| orig_target.hmi_type.clone().unwrap_or_default());

    let all_streams: Vec<(String, Vec<u8>)> = swx::all_streams(&mut cfb)
        .into_iter()
        .map(|(p, b)| (p.replace('\\', "/"), b))
        .collect();
    let prefix = format!("/Targets/{}/", orig_target.storage);
    let stream_map: BTreeMap<String, Vec<u8>> = all_streams
        .into_iter()
        .filter(|(p, _)| p.starts_with(&prefix))
        .collect();
    let doc_bytes = stream_map
        .get(&format!("{prefix}PrimaryTarget/Document"))
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let screen_list = screens::screens(&stream_map);
    let subs = subsystems::read_subsystems(&mut cfb, idx).ok();

    let mut db = match (
        swx::stream(&mut cfb, "/Services/TagDatabase"),
        swx::stream(&mut cfb, "/Services/NameServer"),
    ) {
        (Some(t), Some(ns)) => TagDb::parse(t, ns).ok(),
        _ => None,
    };
    let has_tag_block = db
        .as_mut()
        .is_some_and(|d| idx < d.targets && d.select(idx).is_ok());
    let active_db = if has_tag_block { db.as_ref() } else { None };
    let used_vars = active_db
        .map(|d| d.vars.iter().filter(|v| !v.system).count())
        .unwrap_or(0);

    // Capabilities before & after
    let before_caps = capabilities_for_model(Some(&current_model));
    let after_caps = capabilities_for_model(Some(new_model));

    let before_dual_eth = catalog
        .as_ref()
        .and_then(|c| c.dual_ethernet(&current_model))
        .unwrap_or(false);
    let after_dual_eth = catalog
        .as_ref()
        .and_then(|c| c.dual_ethernet(new_model))
        .unwrap_or(false);

    let mut capability_changes = Vec::new();
    if before_caps.supports_backlight_color != after_caps.supports_backlight_color {
        capability_changes.push(format!(
            "BacklightColor: {} -> {}",
            before_caps.supports_backlight_color, after_caps.supports_backlight_color
        ));
    }
    if before_dual_eth != after_dual_eth {
        capability_changes.push(format!("DualEthernet: {before_dual_eth} -> {after_dual_eth}"));
    }
    if let Some(ref cat) = catalog {
        let cur_res = model_resolution(cat, &current_model);
        let new_res = model_resolution(cat, new_model);
        if cur_res != new_res {
            capability_changes.push(format!(
                "Resolution: {} -> {}",
                cur_res.as_deref().unwrap_or("unknown"),
                new_res.as_deref().unwrap_or("unknown")
            ));
        }
    }

    // Validate BEFORE
    let mut before_diags = Vec::new();
    run_target_rules(
        &orig_target,
        doc_bytes,
        before_dual_eth,
        used_vars,
        subs.as_ref(),
        active_db,
        &screen_list,
        &stream_map,
        &before_caps,
        &mut before_diags,
    );

    // Validate AFTER (simulated target with new_model)
    let mut migrated_target = orig_target.clone();
    migrated_target.model = Some(new_model.to_owned());
    let mut after_diags = Vec::new();
    run_target_rules(
        &migrated_target,
        doc_bytes,
        after_dual_eth,
        used_vars,
        subs.as_ref(),
        active_db,
        &screen_list,
        &stream_map,
        &after_caps,
        &mut after_diags,
    );

    let before_errors = count_sev(&before_diags, Severity::Error);
    let before_warnings = count_sev(&before_diags, Severity::Warning);
    let after_errors = count_sev(&after_diags, Severity::Error);
    let after_warnings = count_sev(&after_diags, Severity::Warning);
    let (new_diagnostics, resolved_diagnostics) = diff_diagnostic_lines(&before_diags, &after_diags);

    Ok(TargetMigrationReport {
        current_model,
        new_model: new_model.to_owned(),
        capability_changes,
        before_errors,
        before_warnings,
        after_errors,
        after_warnings,
        new_diagnostics,
        resolved_diagnostics,
    })
}

// ============================================================================
// 3. Variable Data-Type Change Impact Analysis
// ============================================================================

/// Simulates changing `variable`'s data type to `new_type` (e.g. `BOOL`, `INT`, `DINT`,
/// `UINT`, `UDINT`, `REAL`, `STRING`) in memory, re-validates all expressions & rules,
/// and reports new/resolved diagnostics plus all affected locations.
pub fn check_variable_type_impact(
    path: &Path,
    variable: &str,
    new_type: &str,
    target: Option<&str>,
) -> VijeoResult<VariableTypeImpactReport> {
    let mut cfb = open_project(path)?;
    let targets = swx::read_targets(&mut cfb, None);
    let selected = select_targets(targets, target)?;

    let all_streams: Vec<(String, Vec<u8>)> = swx::all_streams(&mut cfb)
        .into_iter()
        .map(|(p, b)| (p.replace('\\', "/"), b))
        .collect();
    let tagdb_bytes = swx::stream(&mut cfb, "/Services/TagDatabase")
        .ok_or_else(|| VijeoError::Internal("Project does not contain /Services/TagDatabase".into()))?;
    let ns_bytes = swx::stream(&mut cfb, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal("Project does not contain /Services/NameServer".into()))?;
    let mut db = TagDb::parse(tagdb_bytes, ns_bytes)?;

    let mut found_old_type: Option<(String, String, bool)> = None;
    let mut before_lines: Vec<String> = Vec::new();
    let mut after_lines: Vec<String> = Vec::new();
    let mut affected: BTreeSet<String> = BTreeSet::new();

    let (new_expr_ty, new_bits, new_is_u32, new_is_block) = parse_type_spec(new_type);

    for (idx, t) in &selected {
        if *idx >= db.targets || db.select(*idx).is_err() {
            continue;
        }
        let rows = db.variables("", true, true);
        let Some(row) = rows
            .iter()
            .find(|r| r.name.eq_ignore_ascii_case(variable))
        else {
            continue;
        };
        let canonical_name = row.name.clone();
        let is_internal = row.source.eq_ignore_ascii_case("Internal");
        found_old_type = Some((canonical_name.clone(), row.data_type.clone(), is_internal));

        let prefix = format!("/Targets/{}/", t.storage);
        let target_streams: Vec<(String, Vec<u8>)> = all_streams
            .iter()
            .filter(|(p, _)| p.starts_with(&prefix))
            .cloned()
            .collect();
        let stream_map: BTreeMap<String, Vec<u8>> = target_streams.iter().cloned().collect();
        let screen_list = screens::screens(&stream_map);

        // Collect affected locations
        let u = usage::scan(&db, &target_streams);
        for (vname, locs) in &u.references {
            if vname.eq_ignore_ascii_case(&canonical_name) {
                affected.extend(locs.iter().cloned());
            }
        }

        // Build before & after variable tables
        let (vars_before, extras_before) = build_var_table(&db);
        let mut vars_after = vars_before.clone();
        let mut extras_after = extras_before.clone();

        if let Some(vi) = vars_after.get_mut(&canonical_name) {
            vi.data_type = new_expr_ty;
            vi.bit_width = new_bits;
        }
        if let Some(ex) = extras_after.get_mut(&canonical_name) {
            ex.is_unsigned_32 = new_is_u32;
            ex.is_block = new_is_block;
        }

        // Check internal UDINT rule (`Error 1110`)
        if is_internal {
            if row.data_type.eq_ignore_ascii_case("UDINT") {
                before_lines.push(format!(
                    "Error 1110: [Variable] [{canonical_name}] [Data Type] invalid selection."
                ));
            }
            if new_type.eq_ignore_ascii_case("UDINT") {
                after_lines.push(format!(
                    "Error 1110: [Variable] [{canonical_name}] [Data Type] invalid selection."
                ));
            }
        }

        // Validate all expressions referencing `canonical_name` in widgets and actions
        let check_expr_pair = |owner: &str,
                               obj: &str,
                               prop: &str,
                               text: &str,
                               expected: Option<ExprType>,
                               opts: &ExprOptions,
                               before_out: &mut Vec<String>,
                               after_out: &mut Vec<String>,
                               affected_out: &mut BTreeSet<String>| {
            let ids = extract_identifiers(text);
            if !ids.iter().any(|id| id.eq_ignore_ascii_case(&canonical_name)) {
                return;
            }
            affected_out.insert(format!("{owner} › {obj} › {prop}"));
            for e in validate_expression_with_options(text, expected, &vars_before, &extras_before, opts) {
                let sev = if e.is_warning() { "Warning" } else { "Error" };
                before_out.push(format!("{sev} {}: [{owner}] [{obj}] [{prop}] {}", e.code, e.message));
            }
            for e in validate_expression_with_options(text, expected, &vars_after, &extras_after, opts) {
                let sev = if e.is_warning() { "Warning" } else { "Error" };
                after_out.push(format!("{sev} {}: [{owner}] [{obj}] [{prop}] {}", e.code, e.message));
            }
        };

        // 1. Widget CExpression blobs
        for s in &screen_list {
            if let Some(go) = stream_map.get(&format!("{}/GraphicalObject", s.dir)) {
                if let Ok(po) = PanelObjects::parse_fast(go) {
                    let mut stack: Vec<&Node> = po.objects.iter().map(|(_, n)| n).collect();
                    while let Some(node) = stack.pop() {
                        let kind = node.kind();
                        let obj_name = node.name();
                        let opts = ExprOptions {
                            suppress_u32_warning: kind == "DataDisplay",
                            ..Default::default()
                        };
                        for (i, expr) in scan_cexpressions(&node.own_bytes()).into_iter().enumerate() {
                            let text = actions::expr_text(&expr);
                            let expected = match expr.l30 {
                                0x20 | 0x02 => Some(ExprType::Bool),
                                0x40 => Some(ExprType::Int),
                                0x80 => Some(ExprType::Real),
                                0x100 => Some(ExprType::String),
                                _ => None,
                            };
                            check_expr_pair(
                                &s.name,
                                &obj_name,
                                &format!("Expression{}", i + 1),
                                &text,
                                expected,
                                &opts,
                                &mut before_lines,
                                &mut after_lines,
                                &mut affected,
                            );
                        }
                        for (_, child) in node.children() {
                            stack.push(child);
                        }
                    }
                }
            }
        }

        // 2. Global & panel actions
        let mut all_actions = Vec::new();
        if let Ok(g) = actions::global_actions_raw(&stream_map) {
            for a in g {
                all_actions.push(("Actions".to_owned(), a));
            }
        }
        for s in &screen_list {
            if let Ok(pa) = actions::panel_actions_raw(&stream_map, &s.dir) {
                for a in pa {
                    all_actions.push((s.name.clone(), a));
                }
            }
        }
        for (owner, a) in all_actions {
            let act_name = a
                .description
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|s| s.to_owned())
                .unwrap_or_else(|| format!("Action{}", a.index));
            if let Some(ref il) = a.interlock {
                check_expr_pair(
                    &owner,
                    &act_name,
                    "Interlock",
                    il,
                    Some(ExprType::Bool),
                    &ExprOptions::default(),
                    &mut before_lines,
                    &mut after_lines,
                    &mut affected,
                );
            }
            if let actions::Trigger::Conditional { ref variable, ref condition } = a.trigger {
                let exp = if condition == "OnDataChange" { None } else { Some(ExprType::Bool) };
                check_expr_pair(
                    &owner,
                    &act_name,
                    "Conditional",
                    variable,
                    exp,
                    &ExprOptions { require_variable: true, ..Default::default() },
                    &mut before_lines,
                    &mut after_lines,
                    &mut affected,
                );
            }
        }
    }

    let Some((canonical, old_type, _)) = found_old_type else {
        return Err(VijeoError::Internal(format!("Variable '{variable}' not found")));
    };

    let (new_diagnostics, resolved_diagnostics) = diff_string_multisets(&before_lines, &after_lines);

    Ok(VariableTypeImpactReport {
        variable: canonical,
        old_type,
        new_type: new_type.to_ascii_uppercase(),
        new_diagnostics,
        resolved_diagnostics,
        affected_locations: affected.into_iter().collect(),
    })
}

// ============================================================================
// Internal Helpers
// ============================================================================

fn open_project(path: &Path) -> VijeoResult<Cfb> {
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("swxcf"))
    {
        swx::open_swx(path)
    } else {
        swx::open_vdz(path)
    }
}

fn select_targets(
    targets: Vec<TargetConfig>,
    filter: Option<&str>,
) -> VijeoResult<Vec<(usize, TargetConfig)>> {
    match filter {
        Some(wanted) => {
            let found: Vec<_> = targets
                .into_iter()
                .enumerate()
                .filter(|(_, t)| t.name.eq_ignore_ascii_case(wanted))
                .collect();
            if found.is_empty() {
                return Err(VijeoError::TargetNotFound(wanted.to_owned()));
            }
            Ok(found)
        }
        None => Ok(targets.into_iter().enumerate().collect()),
    }
}

fn capabilities_for_model(model: Option<&str>) -> HmiCapabilities {
    HmiCapabilities {
        supports_backlight_color: model.is_some_and(|m| {
            let upper = m.to_ascii_uppercase();
            upper.contains("HMISTO5")
                || upper.contains("XBTGC1")
                || upper.contains("XBTGT11")
                || upper.contains("XBTGK2120")
        }),
        ..Default::default()
    }
}

fn load_catalog_best_effort(models_dir: Option<&Path>) -> Option<Catalog> {
    if let Some(dir) = models_dir {
        if let Ok(c) = Catalog::load(dir) {
            return Some(c);
        }
        if let Some(parent) = dir.parent() {
            if let Ok(c) = Catalog::load(parent) {
                return Some(c);
            }
        }
    }
    let default_vf = Path::new(r"C:\Program Files (x86)\Schneider Electric\Vijeo-Designer 6.3\Vijeo-Frame");
    if default_vf.is_dir() {
        return Catalog::load(default_vf).ok();
    }
    None
}

fn model_resolution(cat: &Catalog, model: &str) -> Option<String> {
    let f = ModelFilter { family: None, creatable: None, text: Some(model.to_owned()) };
    let upper = model.to_ascii_uppercase();
    cat.filter(&f)
        .into_iter()
        .find(|m| {
            m.internal_name.eq_ignore_ascii_case(model)
                || m.name.eq_ignore_ascii_case(model)
                || m.internal_name.to_ascii_uppercase().contains(&upper)
                || m.name.to_ascii_uppercase().contains(&upper)
        })
        .and_then(|m| match (m.screen_width, m.screen_height) {
            (Some(w), Some(h)) => Some(format!("{w}x{h}")),
            _ => None,
        })
}

#[allow(clippy::too_many_arguments)]
fn run_target_rules(
    target: &TargetConfig,
    doc_bytes: &[u8],
    dual_eth: bool,
    used_vars: usize,
    subs: Option<&crate::subsystems::SubsystemsReport>,
    active_db: Option<&TagDb>,
    screen_list: &[ScreenFile],
    stream_map: &BTreeMap<String, Vec<u8>>,
    caps: &HmiCapabilities,
    out: &mut Vec<RawDiagnostic>,
) {
    rules::target::validate_target(
        target,
        doc_bytes,
        dual_eth,
        None,
        used_vars,
        subs.map(|s| &s.security),
        out,
    );
    if let Some(tag_db) = active_db {
        rules::tagdb::validate_tagdb(target, tag_db, out);
    }
    rules::subsystems::validate_subsystems(
        target,
        subs.map(|s| &s.security),
        subs.map(|s| &s.recipes),
        subs.map(|s| &s.data_logging),
        active_db,
        out,
    );
    rules::hmi::validate_hmi_configured(
        rules::hmi::HmiTarget::Config(target),
        doc_bytes,
        screen_list,
        stream_map,
        active_db,
        caps,
        out,
    );
    rules::io::validate_io(target, out);
}

fn count_sev(diags: &[RawDiagnostic], sev: Severity) -> usize {
    diags.iter().filter(|d| d.severity == sev).count()
}

fn diff_diagnostic_lines(before: &[RawDiagnostic], after: &[RawDiagnostic]) -> (Vec<String>, Vec<String>) {
    let b: Vec<String> = before.iter().map(|d| d.line.clone()).collect();
    let a: Vec<String> = after.iter().map(|d| d.line.clone()).collect();
    diff_string_multisets(&b, &a)
}

fn diff_string_multisets(before: &[String], after: &[String]) -> (Vec<String>, Vec<String>) {
    let mut b_counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut a_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for s in before {
        *b_counts.entry(s.as_str()).or_default() += 1;
    }
    for s in after {
        *a_counts.entry(s.as_str()).or_default() += 1;
    }
    let mut added = Vec::new();
    for (s, &ac) in &a_counts {
        let bc = b_counts.get(s).copied().unwrap_or(0);
        for _ in 0..ac.saturating_sub(bc) {
            added.push((*s).to_owned());
        }
    }
    let mut resolved = Vec::new();
    for (s, &bc) in &b_counts {
        let ac = a_counts.get(s).copied().unwrap_or(0);
        for _ in 0..bc.saturating_sub(ac) {
            resolved.push((*s).to_owned());
        }
    }
    (added, resolved)
}

fn parse_type_spec(ty: &str) -> (ExprType, u8, bool, bool) {
    match ty.trim().to_ascii_uppercase().as_str() {
        "BOOL" | "DISCRETE" => (ExprType::Bool, 1, false, false),
        "INT" | "UINT" | "INTEGER" | "BITFIELD16" => (ExprType::Int, 16, false, false),
        "DINT" | "BITFIELD32" => (ExprType::Int, 32, false, false),
        "UDINT" => (ExprType::Int, 32, true, false),
        "REAL" | "FLOAT" => (ExprType::Real, 32, false, false),
        "STRING" => (ExprType::String, 0, false, false),
        t if t.starts_with("BLOCK") => (ExprType::Int, 32, false, true),
        _ => (ExprType::Unknown, 32, false, false),
    }
}

fn scan_cexpressions(bytes: &[u8]) -> Vec<Expr> {
    let magic = EXPR_MAGIC.to_le_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 16 <= bytes.len() {
        if bytes[i..i + 4] == magic {
            let mut r = Reader::new(&bytes[i..]);
            if let Ok(e) = Expr::parse(&mut r) {
                let consumed = r.p.max(4);
                out.push(e);
                i += consumed;
                continue;
            }
        }
        i += 1;
    }
    out
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn corpus(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus")
            .join(name)
    }

    #[test]
    fn audit_unused_on_mcp_carpetas() {
        let p = corpus("McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let report = audit_unused(&p, None).expect("audit_unused");
        assert!(report.total_variables > 0);
        assert!(report.referenced_variables > 0);
        assert!(!report.cross_references.is_empty());
        assert!(report.unused_variables.len() + report.referenced_variables == report.total_variables);
    }

    #[test]
    fn target_migration_resolves_backlight_errors_on_mcp_carpetas() {
        let p = corpus("McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let rep = check_target_migration(
            &p,
            "HMISTO531_532",
            "Model_HMISTO531",
            None,
        )
        .expect("check_target_migration");
        assert_eq!(rep.before_errors, 2);
        assert_eq!(rep.after_errors, 0);
        assert_eq!(rep.resolved_diagnostics.len(), 2);
        assert!(rep.resolved_diagnostics.iter().all(|l| l.contains("Error 2841")));
        assert!(rep.capability_changes.iter().any(|c| c.contains("BacklightColor: false -> true")));
    }

    #[test]
    fn variable_type_impact_detects_type_mismatch_on_mcp_carpetas() {
        let p = corpus("McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        // `diNumberofActAlarms` is used as a Bool condition in SwitchCMD_01; changing it to STRING must trigger Error 4340
        let rep = check_variable_type_impact(
            &p,
            "diNumberofActAlarms",
            "STRING",
            None,
        )
        .expect("check_variable_type_impact");
        assert_eq!(rep.variable, "diNumberofActAlarms");
        assert_eq!(rep.new_type, "STRING");
        assert!(!rep.affected_locations.is_empty());
        assert!(
            rep.new_diagnostics.iter().any(|d| d.contains("Error 4340")),
            "expected Error 4340 in {:?}",
            rep.new_diagnostics
        );
    }
}
