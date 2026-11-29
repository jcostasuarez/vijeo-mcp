//! HMI validation rules (`<TargetName> - HMI` section).
//!
//! Mirrors `HMIManagers.dll` (`CActionList::Validate`, `CActionsManager::Validate`,
//! `CTrigger*::Validate`) and `ExprMgr.dll` (`CPWExpressionMgr::Validate`) over
//! decoded panels, popup windows, widgets, smart objects, animations, actions,
//! and embedded `CExpression` (`0x3F3`) blobs.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::actions::{self, StoredAction, Trigger};
use crate::objects::{Node, PanelObjects};
use crate::screens::{self, ScreenFile};
use crate::tagdb::{prop, TagDb};
use crate::validator::catalog::{self, RawDiagnostic, Severity};
use crate::validator::expr::{
    validate_expression_with_options, ExprOptions, ExprType, VarExtra, VarInfo,
};
use crate::widgets::action::{Action, Op};
use crate::widgets::bin::Reader;
use crate::widgets::expr::{Expr, EXPR_MAGIC};
use crate::widgets::smartobj::{self, PropValue};

/// Hardware / target feature capabilities relevant to HMI validation rules.
#[derive(Debug, Clone)]
pub struct HmiCapabilities {
    pub time_management_enabled: bool,
    pub supports_backlight_color: bool,
    /// If non-empty, restricts allowed backlight color IDs (`Error 2842`).
    pub supported_backlight_colors: Vec<u32>,
    pub supports_video: bool,
    pub supports_snapshot: bool,
    pub supports_sound: bool,
    pub has_forms: bool,
    pub has_cf_slot: bool,
    pub low_space_notification_enabled: bool,
    pub supports_on_shutdown: bool,
}

impl Default for HmiCapabilities {
    fn default() -> Self {
        Self {
            time_management_enabled: true,
            supports_backlight_color: true,
            supported_backlight_colors: Vec::new(),
            supports_video: true,
            supports_snapshot: true,
            supports_sound: true,
            has_forms: false,
            has_cf_slot: true,
            low_space_notification_enabled: false,
            supports_on_shutdown: true,
        }
    }
}

/// Derives known HMI hardware capabilities from the target's model name (`TargetInfo\Models_*.dat`).
pub fn capabilities_for_model(model: Option<&str>) -> HmiCapabilities {
    let mut caps = HmiCapabilities::default();
    if let Some(m) = model {
        let upper = m.to_ascii_uppercase();
        caps.supports_backlight_color = upper.contains("HMISTO5")
            || upper.contains("XBTGC1")
            || upper.contains("XBTGT11")
            || upper.contains("XBTGK2120");
    }
    caps
}

/// Fast pre-flight validation of a single newly built or edited widget [`Node`] before writing
/// to `.SwxCF` or pasting into Vijeo-Frame.
///
/// Validates all embedded `CExpression` (`0x3F3`) blobs (`4310`, `4313`, `4335`, `4340`, `4401`,
/// `8060`, `8061`, `8065`, `8080`) and `Switch` action lists (`2008`, `2630`, `2841`, `2842`).
/// Only `Severity::Error` diagnostics reject the write; warnings do not block.
pub fn preflight_widget_node(
    panel_name: &str,
    node: &Node,
    db: &TagDb,
    caps: &HmiCapabilities,
) -> Result<(), String> {
    let (vars, extras) = build_var_table(db);
    if vars.is_empty() {
        return Ok(());
    }
    let mut errs: Vec<String> = Vec::new();
    let mut emit = |sev: Severity, code: u32, body: String| {
        if sev == Severity::Error {
            errs.push(catalog::format_diag(sev, code, body));
        }
    };

    fn walk<F>(
        panel_name: &str,
        node: &Node,
        vars: &HashMap<String, VarInfo>,
        extras: &HashMap<String, VarExtra>,
        caps: &HmiCapabilities,
        emit: &mut F,
    ) where
        F: FnMut(Severity, u32, String),
    {
        let obj_name = node.name();
        let kind = node.kind();

        if kind == "Switch" {
            if let Ok((when_touch, while_touch, when_release)) =
                actions::parse_switch_actions(node.class_data())
            {
                for (list_name, list) in [
                    ("WhenTouch", &when_touch),
                    ("WhileTouch", &while_touch),
                    ("WhenRelease", &when_release),
                ] {
                    if !list.is_empty() {
                        check_action_list(
                            panel_name,
                            &format!("{obj_name}:{list_name}"),
                            None,
                            list,
                            vars,
                            extras,
                            caps,
                            emit,
                        );
                    }
                }
            }
        }

        let own = node.own_bytes();
        let suppress_u32 = kind == "DataDisplay";
        for (idx, expr) in scan_cexpressions(&own).into_iter().enumerate() {
            let text = actions::expr_text(&expr);
            if text.trim().is_empty() {
                continue;
            }
            let expected = expr_expected_type(&expr);
            let opts = ExprOptions {
                suppress_u32_warning: suppress_u32,
                allow_placeholders: !expr.placeholders.is_empty(),
                ..Default::default()
            };
            check_expr_str(
                panel_name,
                &obj_name,
                &format!("Expression{}", idx + 1),
                &text,
                expected,
                &opts,
                vars,
                extras,
                emit,
            );
        }

        for (_, child) in node.children() {
            walk(panel_name, child, vars, extras, caps, emit);
        }
    }

    walk(panel_name, node, &vars, &extras, caps, &mut emit);

    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("; "))
    }
}

/// Fast pre-flight validation of a single [`StoredAction`] before writing `ActionsManagerStream`.
///
/// Checks `Error 2061` (TimeManagement disabled for Periodic/Scheduled), trigger/interlock/operation
/// expressions (`4310`, `4313`, `4335`, `4340`, `8060`-`8080`), and action sequence/capability rules
/// (`2008`, `2608`, `2630`, `2841`, `2842`). Only `Severity::Error` diagnostics reject the write.
pub fn preflight_stored_action(
    owner: &str,
    action: &StoredAction,
    db: &TagDb,
    caps: &HmiCapabilities,
) -> Result<(), String> {
    let (vars, extras) = build_var_table(db);
    let mut errs: Vec<String> = Vec::new();
    let mut emit = |sev: Severity, code: u32, body: String| {
        if sev == Severity::Error {
            errs.push(catalog::format_diag(sev, code, body));
        }
    };
    check_stored_actions(
        owner,
        None,
        std::slice::from_ref(action),
        &vars,
        &extras,
        caps,
        &mut emit,
    );
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("; "))
    }
}

/// Builds the `ExprMgr` variable symbol table (`VarInfo` + `VarExtra`) from `TagDb`.
pub fn build_var_table(db: &TagDb) -> (HashMap<String, VarInfo>, HashMap<String, VarExtra>) {
    let mut vars = HashMap::new();
    let mut extras = HashMap::new();

    for row in db.variables("", true, true) {
        let raw_ty = row.data_type.trim();
        let (base_ty_str, parsed_arr_len) = if let (Some(lb), Some(rb)) = (raw_ty.find('['), raw_ty.rfind(']')) {
            let len = raw_ty[lb + 1..rb].trim().parse::<u32>().ok().filter(|&n| n > 0);
            (raw_ty[..lb].trim(), len)
        } else {
            (
                raw_ty,
                row.extra
                    .get("ArrayDimension")
                    .or_else(|| row.extra.get("array_dimension"))
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .filter(|&n| n > 0),
            )
        };
        let lower_ty = base_ty_str.to_ascii_uppercase();
        let (data_type, bit_width, is_u32, is_block) = match lower_ty.as_str() {
            "BOOL" | "DISCRETE" => (ExprType::Bool, 1u8, false, false),
            "INT" | "UINT" | "INTEGER" | "BITFIELD16" => (ExprType::Int, 16u8, false, false),
            "DINT" | "BITFIELD32" => (ExprType::Int, 32u8, false, false),
            "UDINT" => (ExprType::Int, 32u8, true, false),
            "REAL" | "FLOAT" => (ExprType::Real, 32u8, false, false),
            "STRING" => (ExprType::String, 0u8, false, false),
            t if t.starts_with("BLOCK") => (ExprType::Int, 32u8, false, true),
            t if t.contains("ARRAY") => (ExprType::Array, 32u8, false, false),
            _ => (ExprType::Unknown, 32u8, false, false),
        };

        let is_array = parsed_arr_len.is_some() || data_type == ExprType::Array;
        let final_ty = if is_array { ExprType::Array } else { data_type };
        let array_len = parsed_arr_len;

        // Look up raw tag properties when available
        let raw_var = db.find_var(&row.name);
        let alarm_enabled = raw_var.is_some_and(|v| {
            v.props.iter().any(|p| p.id == prop::ALARM_GROUP && p.int().is_some_and(|id| id != 0))
        });

        vars.insert(
            row.name.clone(),
            VarInfo {
                name: row.name.clone(),
                data_type: final_ty,
                array_len,
                is_read_only: false,
                bit_width,
            },
        );
        extras.insert(
            row.name.clone(),
            VarExtra {
                is_block,
                is_unsigned_32: is_u32,
                is_reference: false,
                is_remote_unreadable: false,
                alarm_enabled,
                is_folder: false,
                array_elem_type: if is_array { Some(data_type) } else { None },
                array_elem_unsigned_32: is_array && is_u32,
            },
        );
    }

    (vars, extras)
}

/// Runs all HMI validation checks for a single target, pushing exact `Main.ENU`-formatted
/// diagnostics into `out` under section `"<TargetName> - HMI"`.
pub fn validate_hmi(
    target_name: &str,
    doc_bytes: &[u8],
    screen_list: &[ScreenFile],
    streams: &BTreeMap<String, Vec<u8>>,
    db: Option<&TagDb>,
    caps: &HmiCapabilities,
    out: &mut Vec<RawDiagnostic>,
) {
    let section = catalog::hmi_section(target_name);

    let mut emit = |severity: Severity, code: u32, body: String| {
        let line = catalog::format_diag(severity, code, body);
        out.push(RawDiagnostic {
            severity,
            code,
            section: section.clone(),
            line,
        });
    };

    let (vars, extras) = db.map(build_var_table).unwrap_or_default();

    // 1. Panel & Popup references (`Error 2010`)
    check_panel_references(target_name, doc_bytes, screen_list, streams, &mut emit);

    // 2. Global Actions (`ActionsManagerStream`)
    if let Ok(global_acts) = actions::global_actions_raw(streams) {
        check_stored_actions(
            "Actions",
            None,
            &global_acts,
            &vars,
            &extras,
            caps,
            &mut emit,
        );
    }

    // 3. Per-panel checks: panel actions, widgets, SmartObjects, TrendGraphs, Switch actions, CExpression blobs
    let so_items = parse_so_manager_data(streams);
    for s in screen_list {
        let panel_name = s.name.as_str();

        // Collect object names and kinds on this panel for `Error 2603` checks
        let mut panel_objs: HashMap<String, String> = HashMap::new();
        let parsed_po = streams
            .get(&format!("{}/GraphicalObject", s.dir))
            .and_then(|go| PanelObjects::parse_fast(go).ok());

        if let Some(ref po) = parsed_po {
            for (_, node) in &po.objects {
                collect_panel_objects(node, &mut panel_objs);
            }
        }

        // Panel-level actions & empty panel check (`Warning 2111`)
        let panel_acts = actions::panel_actions_raw(streams, &s.dir);
        let has_actions = panel_acts.as_ref().is_ok_and(|acts| !acts.is_empty());
        if s.group != screens::MASTER && s.objects == 0 && !has_actions {
            let w = catalog::warn_2111_empty_panel(&section, target_name, panel_name);
            emit(w.severity, w.code, w.line.strip_prefix("Warning 2111: ").unwrap_or(&w.line).to_owned());
        }
        if let Ok(panel_acts) = panel_acts {
            check_stored_actions(
                panel_name,
                Some(&panel_objs),
                &panel_acts,
                &vars,
                &extras,
                caps,
                &mut emit,
            );
        }

        // Walk widgets on panel
        if let Some(ref po) = parsed_po {
            for (_, node) in &po.objects {
                validate_widget_node(
                    panel_name,
                    node,
                    &panel_objs,
                    &so_items,
                    db,
                    &vars,
                    &extras,
                    caps,
                    &mut emit,
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Panel & Popup Reference Validation (`Error 2010`)
// ---------------------------------------------------------------------------

fn check_panel_references<F>(
    target_name: &str,
    doc_bytes: &[u8],
    screen_list: &[ScreenFile],
    streams: &BTreeMap<String, Vec<u8>>,
    emit: &mut F,
) where
    F: FnMut(Severity, u32, String),
{
    let base_ids: BTreeSet<u32> = screen_list
        .iter()
        .filter(|s| s.group == screens::BASE)
        .map(|s| s.id)
        .collect();
    let popup_ids: BTreeSet<u32> = screen_list
        .iter()
        .filter(|s| s.group == screens::POPUP)
        .map(|s| s.id)
        .collect();

    if let Some(init_id) = actions::initial_panel_id(doc_bytes) {
        if !base_ids.is_empty() && !base_ids.contains(&init_id) {
            emit(
                Severity::Error,
                2010,
                format!("[{target_name}] [InitialPanelID] [P{init_id}] invalid selection."),
            );
        }
    }

    for r in actions::collect_panel_refs(streams) {
        if r.kind == "PopupClose" && r.panel_id == u32::MAX {
            if !r.from_popup {
                emit(
                    Severity::Error,
                    2010,
                    format!("[{}] [PopupClose] [P-1] invalid selection.", r.location),
                );
            }
            continue;
        }
        if r.is_popup {
            if !popup_ids.contains(&r.panel_id) {
                emit(
                    Severity::Error,
                    2010,
                    format!("[{}] [{}] [P{}] invalid selection.", r.location, r.kind, r.panel_id),
                );
            }
        } else if !base_ids.contains(&r.panel_id) {
            emit(
                Severity::Error,
                2010,
                format!("[{}] [{}] [P{}] invalid selection.", r.location, r.kind, r.panel_id),
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Actions, Triggers & Operations (`HMIManagers.dll`)
// ---------------------------------------------------------------------------

fn check_stored_actions<F>(
    owner: &str,
    panel_objs: Option<&HashMap<String, String>>,
    stored: &[StoredAction],
    vars: &HashMap<String, VarInfo>,
    extras: &HashMap<String, VarExtra>,
    caps: &HmiCapabilities,
    emit: &mut F,
) where
    F: FnMut(Severity, u32, String),
{
    for a in stored {
        let act_label = a
            .description
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| s.to_owned())
            .unwrap_or_else(|| format!("Action{}", a.index));

        // Trigger rules (`CTrigger*::Validate`)
        match &a.trigger {
            Trigger::Periodic { .. } | Trigger::Scheduled { .. } => {
                if !caps.time_management_enabled {
                    emit(
                        Severity::Error,
                        2061,
                        format!(
                            "[{owner}] [{act_label}] [Trigger] Time-Based features cannot be used when Time Management Property is set to Disabled."
                        ),
                    );
                }
            }
            Trigger::Event { event } => {
                if event == "OnShutdown" && !caps.supports_on_shutdown {
                    emit(
                        Severity::Error,
                        2800,
                        format!(
                            "[{owner}] [{act_label}] [On Shutdown] On Shutdown event is not supported by the current target."
                        ),
                    );
                } else if event == "OnLowSpace" {
                    if !caps.has_cf_slot {
                        emit(
                            Severity::Error,
                            4420,
                            format!(
                                "[{owner}] [{act_label}] [Low Space] Low Space event is not supported in the target without CF slot."
                            ),
                        );
                    } else if !caps.low_space_notification_enabled {
                        emit(
                            Severity::Error,
                            4421,
                            format!(
                                "[{owner}] [{act_label}] [Low Space] Must enable target's Low Space Notification for Low Space event trigger."
                            ),
                        );
                    }
                }
            }
            Trigger::Conditional { variable, condition } => {
                if !vars.is_empty() && !variable.is_empty() {
                    let expected = if condition == "OnDataChange" {
                        None
                    } else {
                        Some(ExprType::Bool)
                    };
                    check_expr_str(
                        owner,
                        &act_label,
                        "Conditional",
                        variable,
                        expected,
                        &ExprOptions { require_variable: true, ..Default::default() },
                        vars,
                        extras,
                        emit,
                    );
                }
            }
            Trigger::VariableAlarm { variable, .. } => {
                if !vars.is_empty() && !variable.is_empty() {
                    check_expr_str(
                        owner,
                        &act_label,
                        "VariableAlarm",
                        variable,
                        None,
                        &ExprOptions {
                            require_variable: true,
                            require_alarm_enabled: true,
                            ..Default::default()
                        },
                        vars,
                        extras,
                        emit,
                    );
                }
            }
            Trigger::AlarmGroup { group_id, group_name, .. } => {
                if *group_id == 0 && group_name.is_empty() {
                    emit(
                        Severity::Error,
                        2608,
                        format!("[{owner}] [{act_label}] [Alarm Group] Alarm group is invalid."),
                    );
                }
            }
        }

        // Interlock expression
        if let Some(ref il) = a.interlock {
            if !vars.is_empty() && !il.trim().is_empty() {
                check_expr_str(
                    owner,
                    &act_label,
                    "Interlock",
                    il,
                    Some(ExprType::Bool),
                    &ExprOptions::default(),
                    vars,
                    extras,
                    emit,
                );
            }
        }

        // Operations list (`CActionList::Validate`)
        let trig_kind = match &a.trigger {
            Trigger::Periodic { .. } => "Periodic",
            Trigger::Scheduled { .. } => "Scheduled",
            Trigger::Conditional { .. } => "Conditional",
            Trigger::Event { .. } => "Event",
            Trigger::VariableAlarm { .. } => "VariableAlarm",
            Trigger::AlarmGroup { .. } => "AlarmGroup",
        };
        let list_ctx = if owner == "Actions" { trig_kind } else { act_label.as_str() };
        check_action_list(owner, list_ctx, panel_objs, &a.operations, vars, extras, caps, emit);
    }
}

/// Validates an action list (`CActionList::Validate`, `HMIManagers.dll` `0x63101fa0`).
#[allow(clippy::too_many_arguments)]
pub fn check_action_list<F>(
    owner: &str,
    action_name: &str,
    panel_objs: Option<&HashMap<String, String>>,
    ops: &[Action],
    vars: &HashMap<String, VarInfo>,
    extras: &HashMap<String, VarExtra>,
    caps: &HmiCapabilities,
    emit: &mut F,
) where
    F: FnMut(Severity, u32, String),
{
    if ops.is_empty() {
        emit(
            Severity::Warning,
            2800,
            format!("[{owner}] [{action_name}] [Action] An operation was not selected for the action."),
        );
        return;
    }

    let mut seen_delay = false;
    let mut seen_popup_close = false;

    for a in ops {
        match &a.op {
            Op::BitMomentaryOn(e) | Op::BitMomentaryOff(e) => {
                // `Error 2630`: Momentary after Delay (`0x63102242`)
                if seen_delay {
                    emit(
                        Severity::Error,
                        2630,
                        format!(
                            "[{owner}] [{action_name}] [Bit] Momentary actions cannot occur after a Delay action."
                        ),
                    );
                }
                // `Warning 2350`: Close Popup before Momentary (`0x631022c0`)
                if seen_popup_close {
                    emit(
                        Severity::Warning,
                        2350,
                        format!(
                            "[{owner}] [{action_name}] [Bit] a close popup window operation occurs before a Momentary On/Off operation."
                        ),
                    );
                }
                if !vars.is_empty() {
                    check_c_expr(owner, action_name, "Destination", e, Some(ExprType::Bool), true, vars, extras, emit);
                }
            }
            Op::BitSet(e) | Op::BitReset(e) | Op::BitToggle(e) => {
                if !vars.is_empty() {
                    check_c_expr(owner, action_name, "Destination", e, Some(ExprType::Bool), true, vars, extras, emit);
                }
            }
            Op::WordSet { dest, value } | Op::WordAdd { dest, value } | Op::WordSubtract { dest, value } => {
                if !vars.is_empty() {
                    check_c_expr(owner, action_name, "Destination", dest, None, true, vars, extras, emit);
                    check_c_expr(owner, action_name, "Source", value, None, false, vars, extras, emit);
                }
            }
            Op::PopupOpen { x, y, .. } => {
                if !vars.is_empty() {
                    check_c_expr(owner, action_name, "X", x, Some(ExprType::Int), false, vars, extras, emit);
                    check_c_expr(owner, action_name, "Y", y, Some(ExprType::Int), false, vars, extras, emit);
                }
            }
            Op::PopupClose(_) => {
                seen_popup_close = true;
            }
            Op::Decision { cond, if_true, if_false } => {
                if !vars.is_empty() {
                    check_c_expr(owner, action_name, "Condition", cond, Some(ExprType::Bool), false, vars, extras, emit);
                }
                if !if_true.is_empty() {
                    check_action_list(owner, action_name, panel_objs, if_true, vars, extras, caps, emit);
                }
                if !if_false.is_empty() {
                    check_action_list(owner, action_name, panel_objs, if_false, vars, extras, caps, emit);
                }
            }
            Op::Other { kind, exprs, strings } => {
                check_other_op(
                    owner,
                    action_name,
                    *kind,
                    exprs,
                    strings,
                    panel_objs,
                    vars,
                    extras,
                    caps,
                    &mut seen_delay,
                    emit,
                );
            }
            Op::ChangePanel(_) | Op::PreviousPanel | Op::PopupOpenCentered(_) | Op::Script { .. } => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn check_other_op<F>(
    owner: &str,
    action_name: &str,
    kind: u32,
    exprs: &[Expr],
    strings: &[String],
    panel_objs: Option<&HashMap<String, String>>,
    vars: &HashMap<String, VarInfo>,
    extras: &HashMap<String, VarExtra>,
    caps: &HmiCapabilities,
    seen_delay: &mut bool,
    emit: &mut F,
) where
    F: FnMut(Severity, u32, String),
{
    // Delay operation (`0x55` / `0x64` / `0xF4` in eNP_ACTION_TYPE)
    if matches!(kind, 0x55 | 0x64 | 0xF4) {
        *seen_delay = true;
    }

    // Backlight Color control (`0xF2` / `0xF3` / `0xF5` / `0xF6` — `Error 2841` & `Error 2842`)
    if matches!(kind, 0xF2 | 0xF3) {
        let sub_ctx = if owner == "Actions" { "Actions" } else { "Special" };
        if !caps.supports_backlight_color {
            emit(
                Severity::Error,
                2841,
                format!("[{owner}][{action_name}][{sub_ctx}][Backlight Color] Target does not support Backlight Color control."),
            );
        } else if !caps.supported_backlight_colors.is_empty() {
            if let Some(color_id) = strings.first().and_then(|s| s.trim().parse::<u32>().ok()) {
                if !caps.supported_backlight_colors.contains(&color_id) {
                    emit(
                        Severity::Error,
                        2842,
                        format!("[{owner}][{action_name}][{sub_ctx}][Backlight Color] The color ID is not supported."),
                    );
                }
            }
        }
    }

    // Copy Data optional drive path (`Error 2008`)
    if matches!(kind, 0xEB | 0xEC) && strings.first().is_some_and(|s| s.trim().is_empty()) {
        emit(
            Severity::Error,
            2008,
            format!("[{owner}] [{action_name}] [Copy Data] The optional drive path is not specified.  Please specify a path."),
        );
    }

    // Sound operations (`Error 2099`)
    if matches!(kind, 0x46 | 0x47) && !caps.supports_sound {
        emit(
            Severity::Error,
            2099,
            format!("[{owner}] [{action_name}] [Sound] Sound operations are not supported by the target."),
        );
    }

    // Video / Snapshot operations (`Error 2603`)
    if matches!(kind, 0xDC..=0xE3) {
        if !caps.supports_video {
            emit(
                Severity::Error,
                2603,
                format!("[{owner}] [{action_name}] [Video] Video is not supported by the target or the Video feature is disabled."),
            );
        } else if let (Some(objs), Some(target_obj)) = (panel_objs, strings.first().filter(|s| !s.is_empty())) {
            if !objs.get(target_obj.as_str()).is_some_and(|k| k.eq_ignore_ascii_case("Video")) {
                emit(
                    Severity::Error,
                    2603,
                    format!("[{owner}] [{action_name}] [{target_obj}] The defined Video object is not on this panel."),
                );
            }
        }
    }

    // Alarm Summary operations (`0x28..=0x37`, `Error 2603`)
    if matches!(kind, 0x28..=0x37) {
        if let (Some(objs), Some(target_obj)) = (panel_objs, strings.first().filter(|s| !s.is_empty())) {
            if !objs.get(target_obj.as_str()).is_some_and(|k| k.contains("Alarm")) {
                emit(
                    Severity::Error,
                    2603,
                    format!("[{owner}] [{action_name}] [{target_obj}] defined Alarm Summary object is not on this panel."),
                );
            }
        }
    }

    // Form print/selection operations (`0x3C` / `0x3D`, `Error 2010`)
    if matches!(kind, 0x3C | 0x3D) && !caps.has_forms {
        emit(
            Severity::Error,
            2010,
            format!("[{owner}] [{action_name}] [Form] invalid selection. No forms have been created for the target."),
        );
    }

    // Validate all embedded expressions
    if !vars.is_empty() {
        for (i, e) in exprs.iter().enumerate() {
            check_c_expr(owner, action_name, &format!("Expr{}", i + 1), e, None, false, vars, extras, emit);
        }
    }
}

// ---------------------------------------------------------------------------
// Widget Tree, SmartObjects, TrendGraph, & CExpression Blob Scanner
// ---------------------------------------------------------------------------

fn collect_panel_objects(node: &Node, out: &mut HashMap<String, String>) {
    let name = node.name();
    if !name.is_empty() {
        out.insert(name, node.kind().to_owned());
    }
    for (_, child) in node.children() {
        collect_panel_objects(child, out);
    }
}

fn parse_so_manager_data(streams: &BTreeMap<String, Vec<u8>>) -> BTreeMap<String, smartobj::SoItem> {
    let mut out = BTreeMap::new();
    let Some((_, bytes)) = streams.iter().find(|(k, _)| k.ends_with("/SOManager/SOManagerData")) else {
        return out;
    };
    let mut r = Reader::new(bytes);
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

fn disabled_placeholders(item: &smartobj::SoItem, props: &[smartobj::Prop]) -> BTreeSet<u32> {
    let mut disabled = BTreeSet::new();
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

#[allow(clippy::too_many_arguments)]
fn validate_widget_node<F>(
    panel_name: &str,
    node: &Node,
    panel_objs: &HashMap<String, String>,
    so_items: &BTreeMap<String, smartobj::SoItem>,
    db: Option<&TagDb>,
    vars: &HashMap<String, VarInfo>,
    extras: &HashMap<String, VarExtra>,
    caps: &HmiCapabilities,
    emit: &mut F,
) where
    F: FnMut(Severity, u32, String),
{
    let obj_name = node.name();
    let kind = node.kind();

    // 1. SmartObject unbound variables (`Error 4336`), skipping placeholders disabled by active combo options
    if let Node::Group { tail, .. } = node {
        let item_key = smartobj::item_id(node);
        if kind == "SmartObject" || item_key.is_some() {
            let group_ver = node.class_data().get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
            if let Some(Ok(parsed_tail)) = group_ver.map(|v| smartobj::Tail::parse(v, tail)) {
                let item = parsed_tail.item.as_ref().or_else(|| item_key.as_deref().and_then(|id| so_items.get(id)));
                let tag_props: Vec<&smartobj::Prop> = parsed_tail
                    .props
                    .iter()
                    .filter(|p| matches!(p.value, PropValue::Tag { .. }))
                    .collect();
                let is_bound = |p: &smartobj::Prop| {
                    p.variable().is_some()
                        || matches!(&p.value, PropValue::Tag { value, expr } if !value.trim().is_empty() || !expr.raw.trim().is_empty())
                };
                if let Some(def) = item {
                    let disabled = disabled_placeholders(def, &parsed_tail.props);
                    for p in tag_props {
                        let inactive = def.placeholder(&p.id).is_some_and(|ph| disabled.contains(&(ph.f8 + 1)));
                        if !inactive && !is_bound(p) {
                            emit(
                                Severity::Error,
                                4336,
                                format!("[{panel_name}] [{obj_name}] [{}] requires a variable.", p.id),
                            );
                        }
                    }
                } else if !tag_props.is_empty() && tag_props.iter().all(|p| !is_bound(p)) {
                    for p in tag_props {
                        emit(
                            Severity::Error,
                            4336,
                            format!("[{panel_name}] [{obj_name}] [{}] requires a variable.", p.id),
                        );
                    }
                }
            }
        }
    }

    // 2. TrendGraph channel data logging (`Error 1392`)
    if kind == "TrendGraph" {
        if let Some(tag_db) = db {
            if let Ok(tg) = crate::widgets::trend::TrendGraph::parse(node.class_data()) {
                for (i, ch) in tg.channels.iter().enumerate() {
                    let Some(var_name) = ch.variable_name() else { continue };
                    let Some(v) = tag_db
                        .find_var(&var_name)
                        .or_else(|| tag_db.vars.iter().find(|v| v.name.eq_ignore_ascii_case(&var_name)))
                    else {
                        continue;
                    };
                    let has_logging = v
                        .props
                        .iter()
                        .any(|p| p.id == prop::LOGGING_GROUP && p.int().is_some_and(|id| id != 0));
                    if !has_logging {
                        emit(
                            Severity::Error,
                            1392,
                            format!(
                                "[{panel_name}] [{obj_name}] [Channel {}] requires a variable with Data Logging enabled.",
                                i + 1
                            ),
                        );
                    }
                }
            }
        }
    }

    // 3. Switch actions (`WhenTouch`, `WhileTouch`, `WhenRelease`)
    if kind == "Switch" {
        if let Ok((when_touch, while_touch, when_release)) = actions::parse_switch_actions(node.class_data()) {
            for (list_name, list) in [
                ("WhenTouch", &when_touch),
                ("WhileTouch", &while_touch),
                ("WhenRelease", &when_release),
            ] {
                if !list.is_empty() {
                    check_action_list(
                        panel_name,
                        &format!("{obj_name}:{list_name}"),
                        Some(panel_objs),
                        list,
                        vars,
                        extras,
                        caps,
                        emit,
                    );
                }
            }
        }
    }

    // 4. Scan all embedded `CExpression` (`0x3F3`) blobs in widget + animations
    if !vars.is_empty() {
        let own = node.own_bytes();
        let mut idx = 0usize;
        for expr in scan_cexpressions(&own) {
            idx += 1;
            let suppress_u32 = kind == "DataDisplay";
            let expected = expr_expected_type(&expr);
            let opts = ExprOptions {
                suppress_u32_warning: suppress_u32,
                allow_placeholders: !expr.placeholders.is_empty(),
                ..Default::default()
            };
            let text = actions::expr_text(&expr);
            if !text.trim().is_empty() {
                check_expr_str(
                    panel_name,
                    &obj_name,
                    &format!("Expression{idx}"),
                    &text,
                    expected,
                    &opts,
                    vars,
                    extras,
                    emit,
                );
            }
        }
    }

    for (_, child) in node.children() {
        validate_widget_node(panel_name, child, panel_objs, so_items, db, vars, extras, caps, emit);
    }
}

/// Scans a raw binary widget/animation buffer for valid `CExpression` (`0x000003F3`) blobs.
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

fn expr_expected_type(e: &Expr) -> Option<ExprType> {
    match e.l30 {
        0x20 | 0x02 => Some(ExprType::Bool),
        0x40 => Some(ExprType::Int),
        0x80 => Some(ExprType::Real),
        0x100 => Some(ExprType::String),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn check_c_expr<F>(
    owner: &str,
    obj: &str,
    prop_name: &str,
    expr: &Expr,
    expected: Option<ExprType>,
    require_variable: bool,
    vars: &HashMap<String, VarInfo>,
    extras: &HashMap<String, VarExtra>,
    emit: &mut F,
) where
    F: FnMut(Severity, u32, String),
{
    let text = actions::expr_text(expr);
    if text.trim().is_empty() && !require_variable {
        return;
    }
    let opts = ExprOptions {
        require_variable,
        allow_placeholders: !expr.placeholders.is_empty(),
        ..Default::default()
    };
    check_expr_str(
        owner,
        obj,
        prop_name,
        &text,
        expected.or_else(|| expr_expected_type(expr)),
        &opts,
        vars,
        extras,
        emit,
    );
}

#[allow(clippy::too_many_arguments)]
fn check_expr_str<F>(
    owner: &str,
    obj: &str,
    prop_name: &str,
    text: &str,
    expected: Option<ExprType>,
    opts: &ExprOptions,
    vars: &HashMap<String, VarInfo>,
    extras: &HashMap<String, VarExtra>,
    emit: &mut F,
) where
    F: FnMut(Severity, u32, String),
{
    for err in validate_expression_with_options(text, expected, vars, extras, opts) {
        let sev = if err.is_warning() { Severity::Warning } else { Severity::Error };
        emit(
            sev,
            err.code,
            format!("[{owner}] [{obj}] [{prop_name}] {}", err.message),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::action::ACTION_VERSION;

    fn dummy_expr(raw: &str) -> Expr {
        Expr {
            raw: raw.to_owned(),
            compiled: String::new(),
            compiled2: String::new(),
            kind: 0,
            l24: 0x20,
            l28: 8,
            l2c: 2,
            lists: Default::default(),
            l30: 0x20,
            flags: 6,
            placeholders: Vec::new(),
        }
    }

    fn make_action(op: Op) -> Action {
        Action { version: ACTION_VERSION, reserved: 0, op, internal_id: 1 }
    }

    #[test]
    fn action_list_checks_2630_2350_2800_2841_2842_2008_2603() {
        let mut vars = HashMap::new();
        vars.insert(
            "Btn".into(),
            VarInfo { name: "Btn".into(), data_type: ExprType::Bool, array_len: None, is_read_only: false, bit_width: 1 },
        );
        let extras = HashMap::new();
        let panel_objs = HashMap::new();

        // Empty action list -> Warning 2800
        let mut diags = Vec::new();
        check_action_list("Panel1", "Act1", Some(&panel_objs), &[], &vars, &extras, &HmiCapabilities::default(), &mut |s, c, b| {
            diags.push((s, c, b));
        });
        assert_eq!(diags[0].0, Severity::Warning);
        assert_eq!(diags[0].1, 2800);

        // Delay + PopupClose + MomentaryOn -> Error 2630 + Warning 2350
        diags.clear();
        let ops = vec![
            make_action(Op::Other { kind: 0x55, exprs: vec![], strings: vec![] }),
            make_action(Op::PopupClose("10001".into())),
            make_action(Op::BitMomentaryOn(dummy_expr("Btn"))),
        ];
        check_action_list("Panel1", "Sw1", Some(&panel_objs), &ops, &vars, &extras, &HmiCapabilities::default(), &mut |s, c, b| {
            diags.push((s, c, b));
        });
        assert!(diags.iter().any(|(s, c, _)| *s == Severity::Error && *c == 2630));
        assert!(diags.iter().any(|(s, c, _)| *s == Severity::Warning && *c == 2350));

        // Backlight Color unsupported -> Error 2841; unsupported color ID -> Error 2842; Copy Data empty path -> Error 2008; AlarmSummary missing -> Error 2603
        diags.clear();
        let ops2 = vec![
            make_action(Op::Other { kind: 0xF2, exprs: vec![], strings: vec!["5".into()] }),
            make_action(Op::Other { kind: 0xEB, exprs: vec![], strings: vec!["".into()] }),
            make_action(Op::Other { kind: 0x28, exprs: vec![], strings: vec!["AlarmSummary01".into()] }),
        ];
        let caps_no_bl = HmiCapabilities { supports_backlight_color: false, ..Default::default() };
        check_action_list("Panel1", "Sw2", Some(&panel_objs), &ops2, &vars, &extras, &caps_no_bl, &mut |s, c, b| {
            diags.push((s, c, b));
        });
        assert!(diags.iter().any(|(_, c, _)| *c == 2841));
        assert!(diags.iter().any(|(_, c, _)| *c == 2008));
        assert!(diags.iter().any(|(_, c, _)| *c == 2603));

        diags.clear();
        let caps_bl_limited = HmiCapabilities {
            supports_backlight_color: true,
            supported_backlight_colors: vec![0, 1, 2],
            ..Default::default()
        };
        check_action_list("Panel1", "Sw2", Some(&panel_objs), &ops2[..1], &vars, &extras, &caps_bl_limited, &mut |s, c, b| {
            diags.push((s, c, b));
        });
        assert!(diags.iter().any(|(_, c, _)| *c == 2842));
    }

    #[test]
    fn trigger_time_management_disabled_emits_2061() {
        let mut diags = Vec::new();
        let stored = vec![StoredAction {
            index: 1,
            trigger_id: 1,
            publish_to: 1,
            trigger: Trigger::Periodic { frequency: 1.0, scheduling: "Normal".into() },
            interlock: None,
            description: Some("Poll".into()),
            operations: vec![make_action(Op::PreviousPanel)],
            interlock_expr: None,
            trigger_expr: None,
            description_null: false,
            description_raw: None,
            group_name_null: false,
        }];
        let caps = HmiCapabilities { time_management_enabled: false, ..Default::default() };
        check_stored_actions("Actions", None, &stored, &HashMap::new(), &HashMap::new(), &caps, &mut |s, c, b| {
            diags.push((s, c, b));
        });
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].0, Severity::Error);
        assert_eq!(diags[0].1, 2061);
    }

    #[test]
    fn mcp_carpetas_hmi_parity() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
        if !path.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&path).unwrap();
        let targets = crate::swx::read_targets(&mut cfb, None);
        let t = &targets[0];
        let prefix = format!("/Targets/{}/", t.storage);
        let all: BTreeMap<String, Vec<u8>> = crate::swx::all_streams(&mut cfb)
            .into_iter()
            .map(|(p, b)| (p.replace('\\', "/"), b))
            .filter(|(p, _)| p.starts_with(&prefix))
            .collect();
        let doc = all.get(&format!("{prefix}PrimaryTarget/Document")).map(Vec::as_slice).unwrap_or(&[]);
        let screens_list = screens::screens(&all);
        let tagdb_b = crate::swx::stream(&mut cfb, "/Services/TagDatabase").unwrap();
        let ns_b = crate::swx::stream(&mut cfb, "/Services/NameServer").unwrap();
        let mut db = TagDb::parse(tagdb_b, ns_b).unwrap();
        db.select(0).unwrap();

        let caps = HmiCapabilities { supports_backlight_color: false, ..Default::default() };
        let mut out = Vec::new();
        validate_hmi(&t.name, doc, &screens_list, &all, Some(&db), &caps, &mut out);
        let err_codes: Vec<u32> = out.iter().filter(|d| d.severity == Severity::Error).map(|d| d.code).collect();
        let warn_codes: Vec<u32> = out.iter().filter(|d| d.severity == Severity::Warning).map(|d| d.code).collect();
        assert_eq!(err_codes, vec![2841, 2841], "unexpected diagnostics: {out:?}");
        assert_eq!(warn_codes, vec![2111], "unexpected warnings: {out:?}");
        assert_eq!(
            out.iter().find(|d| d.code == 2841).unwrap().line,
            "Error 2841: [Actions][Conditional][Actions][Backlight Color] Target does not support Backlight Color control."
        );
    }

    #[test]
    fn preflight_stored_action_rejects_2061_2630_2841_and_expr_errors() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
        if !path.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&path).unwrap();
        let tagdb_b = crate::swx::stream(&mut cfb, "/Services/TagDatabase").unwrap();
        let ns_b = crate::swx::stream(&mut cfb, "/Services/NameServer").unwrap();
        let mut db = TagDb::parse(tagdb_b, ns_b).unwrap();
        db.select(0).unwrap();

        // 1. Trigger::Scheduled with TimeManagement disabled -> Error 2061
        let sched = StoredAction {
            index: 1,
            trigger_id: 1,
            publish_to: 1,
            trigger: Trigger::Scheduled {
                kind: "Daily".into(),
                hour: 8,
                minute: 0,
                repeat_minutes: 0,
                days_mask: 0,
            },
            interlock: None,
            description: Some("DailySync".into()),
            operations: vec![make_action(Op::PreviousPanel)],
            interlock_expr: None,
            trigger_expr: None,
            description_null: false,
            description_raw: None,
            group_name_null: false,
        };
        let caps_no_tm = HmiCapabilities { time_management_enabled: false, ..Default::default() };
        let err_2061 = preflight_stored_action("Actions", &sched, &db, &caps_no_tm).unwrap_err();
        assert!(err_2061.contains("Error 2061"), "got: {err_2061}");

        // 2. Backlight Color on TFT -> Error 2841
        let bl = StoredAction {
            index: 2,
            trigger_id: 2,
            publish_to: 1,
            trigger: Trigger::Event { event: "OnStartup".into() },
            interlock: None,
            description: None,
            operations: vec![make_action(Op::Other { kind: 0xF2, exprs: vec![], strings: vec!["1".into()] })],
            interlock_expr: None,
            trigger_expr: None,
            description_null: false,
            description_raw: None,
            group_name_null: false,
        };
        let caps_tft = capabilities_for_model(Some("Model_HMIGTO6310"));
        let err_2841 = preflight_stored_action("Actions", &bl, &db, &caps_tft).unwrap_err();
        assert!(err_2841.contains("Error 2841"), "got: {err_2841}");

        // 3. Momentary after Delay -> Error 2630
        let mom = StoredAction {
            index: 3,
            trigger_id: 3,
            publish_to: 1,
            trigger: Trigger::Event { event: "OnStartup".into() },
            interlock: None,
            description: None,
            operations: vec![
                make_action(Op::Other { kind: 0x55, exprs: vec![], strings: vec![] }),
                make_action(Op::BitMomentaryOn(dummy_expr("xRTCSyncDone"))),
            ],
            interlock_expr: None,
            trigger_expr: None,
            description_null: false,
            description_raw: None,
            group_name_null: false,
        };
        let err_2630 = preflight_stored_action("Actions", &mom, &db, &HmiCapabilities::default()).unwrap_err();
        assert!(err_2630.contains("Error 2630"), "got: {err_2630}");

        // 4. Undefined variable / div-by-zero in Interlock -> Error 4335 / Error 8080
        let bad_il = StoredAction {
            index: 4,
            trigger_id: 4,
            publish_to: 1,
            trigger: Trigger::Event { event: "OnStartup".into() },
            interlock: Some("10 / 0 == 1".into()),
            description: None,
            operations: vec![make_action(Op::PreviousPanel)],
            interlock_expr: None,
            trigger_expr: None,
            description_null: false,
            description_raw: None,
            group_name_null: false,
        };
        let err_8080 = preflight_stored_action("Actions", &bad_il, &db, &HmiCapabilities::default()).unwrap_err();
        assert!(err_8080.contains("Error 8080"), "got: {err_8080}");
    }
}
