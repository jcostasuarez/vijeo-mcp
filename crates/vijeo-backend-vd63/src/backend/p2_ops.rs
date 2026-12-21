//! P2 offline backend helpers & executors for `Vd63Backend` and `vdz_batch`:
//! - P2 #1: Advanced Recipes mapping (`map_recipe_edit_op_p2`)
//! - P2 #2: Native Actions mapping (`map_native_action_edit_op`) & Target Scripts (`run_vdz_scripts`)
//! - P2 #3: Resource Libraries mapping & CRUD (`map_resource_summary`, `apply_resource_edit_ops_on_cfb`, `run_vdz_resource_edit`)
//! - P2 #4: Offline Toolchest browse/inspect & path resolution (`resolve_toolchest_roots`, `resolve_toolchest_part`, `run_vdz_toolchest`)
//! - P2 #5: DataFiles, FunctionKeys/IlluminatedSwitches, and Target Peripherals (`apply_data_files_on_cfb`, `apply_function_keys_on_cfb`, `apply_peripherals_on_cfb`, and standalone `Vd63Backend` handlers)

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use vijeo_core::*;

use crate::{actions, panel_ops, peripherals, script, subsystems, swx, vdz};

use super::offline_ops::{check_vdz_or_swx_input, target_index};
use super::{check_vdz_input, Cfb, Vd63Backend};

// ============================================================================
// Base64 helper (RFC 4648 standard alphabet, ignores ASCII whitespace)
// ============================================================================

pub(super) fn decode_base64(input: &str, field: &str) -> VijeoResult<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return Err(VijeoError::invalid(field, "invalid base64 length (must be a multiple of 4)"));
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.as_chunks::<4>().0 {
        let a = val(chunk[0]).ok_or_else(|| VijeoError::invalid(field, "invalid base64 character"))?;
        let b = val(chunk[1]).ok_or_else(|| VijeoError::invalid(field, "invalid base64 character"))?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2]).ok_or_else(|| VijeoError::invalid(field, "invalid base64 character"))?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3]).ok_or_else(|| VijeoError::invalid(field, "invalid base64 character"))?;
                out.push((c << 6) | d);
            }
        } else if chunk[3] != b'=' {
            return Err(VijeoError::invalid(field, "invalid base64 padding"));
        }
    }
    Ok(out)
}

// ============================================================================
// P2 #1: Advanced Recipes mapping
// ============================================================================

fn map_send_mode(m: RecipeSendMode) -> subsystems::RecipeSendMode {
    match m {
        RecipeSendMode::Conditional => subsystems::RecipeSendMode::Conditional,
        RecipeSendMode::Unconditional => subsystems::RecipeSendMode::Unconditional,
    }
}

fn map_group_type(t: RecipeGroupType) -> subsystems::RecipeGroupType {
    match t {
        RecipeGroupType::Normal => subsystems::RecipeGroupType::Normal,
        RecipeGroupType::Parison => subsystems::RecipeGroupType::Parison,
    }
}

fn map_download_location(d: RecipeDownloadLocation) -> subsystems::RecipeDownloadLocation {
    match d {
        RecipeDownloadLocation::MainDrive => subsystems::RecipeDownloadLocation::MainDrive,
        RecipeDownloadLocation::SecondaryDrive => subsystems::RecipeDownloadLocation::SecondaryDrive,
        RecipeDownloadLocation::OptionalDrive => subsystems::RecipeDownloadLocation::OptionalDrive,
    }
}

fn map_ingredient_selector(sel: &IngredientSelector) -> subsystems::IngredientSelector {
    match sel {
        IngredientSelector::Index(i) => subsystems::IngredientSelector::Index(*i),
        IngredientSelector::Label(s) => subsystems::IngredientSelector::Label(s.clone()),
    }
}

pub(super) fn map_recipe_edit_op_p2(op: &RecipeEditOp) -> subsystems::RecipeEditOp {
    match op {
        RecipeEditOp::AddGroup { name, label, ingredients } => subsystems::RecipeEditOp::AddGroup {
            name: name.clone(),
            label: label.clone(),
            ingredients: ingredients
                .iter()
                .map(|ing| subsystems::NewRecipeIngredient { label: ing.label.clone(), variable: ing.variable.clone() })
                .collect(),
        },
        RecipeEditOp::DeleteGroup { group } => subsystems::RecipeEditOp::DeleteGroup { group: group.clone() },
        RecipeEditOp::EditGroup { group, changes } => subsystems::RecipeEditOp::EditGroup {
            group: group.clone(),
            changes: subsystems::RecipeGroupChanges {
                name: changes.name.clone(),
                label: changes.label.clone(),
                id: changes.id,
                send_mode: changes.send_mode.map(map_send_mode),
                access_rights: changes.access_rights,
                group_type: changes.group_type.map(map_group_type),
                recipe_control_id: changes.recipe_control_id,
                data_location: changes.data_location.map(map_download_location),
            },
        },
        RecipeEditOp::EditManager { changes } => subsystems::RecipeEditOp::EditManager {
            changes: subsystems::RecipeManagerChanges {
                project_identifier: changes.project_identifier.clone(),
                download_to: changes.download_to.map(map_download_location),
            },
        },
        RecipeEditOp::AddIngredient { group, ingredient } => subsystems::RecipeEditOp::AddIngredient {
            group: group.clone(),
            ingredient: subsystems::AddIngredientSpec {
                label: ingredient.label.clone(),
                variable: ingredient.variable.clone(),
                data_type: ingredient.data_type.clone(),
                create_variable: ingredient.create_variable,
                default_value: ingredient.default_value.clone(),
                min: ingredient.min.clone(),
                max: ingredient.max.clone(),
                editable: ingredient.editable,
                insert_at: ingredient.insert_at,
            },
        },
        RecipeEditOp::RemoveIngredient { group, ingredient } => subsystems::RecipeEditOp::RemoveIngredient {
            group: group.clone(),
            ingredient: map_ingredient_selector(ingredient),
        },
        RecipeEditOp::EditIngredient { group, ingredient, changes } => subsystems::RecipeEditOp::EditIngredient {
            group: group.clone(),
            ingredient: map_ingredient_selector(ingredient),
            changes: subsystems::IngredientChanges {
                label: changes.label.clone(),
                variable: changes.variable.clone(),
                data_type: changes.data_type.clone(),
                min: changes.min.clone(),
                max: changes.max.clone(),
                editable: changes.editable,
            },
        },
        RecipeEditOp::AddRecipe { group, name, label, values } => subsystems::RecipeEditOp::AddRecipe {
            group: group.clone(),
            name: name.clone(),
            label: label.clone(),
            values: values.clone(),
        },
        RecipeEditOp::SetRecipe { group, name, label, values } => subsystems::RecipeEditOp::SetRecipe {
            group: group.clone(),
            name: name.clone(),
            label: label.clone(),
            values: values.clone(),
        },
        RecipeEditOp::DeleteRecipe { group, name } => subsystems::RecipeEditOp::DeleteRecipe {
            group: group.clone(),
            name: name.clone(),
        },
        RecipeEditOp::RenameGroup { group, new_name, label } => subsystems::RecipeEditOp::RenameGroup {
            group: group.clone(),
            new_name: new_name.clone(),
            label: label.clone(),
        },
    }
}

// ============================================================================
// P2 #2: Native Actions mapping & Target Scripts (`vdz_scripts`)
// ============================================================================

fn map_action_trigger(t: &ActionTriggerSpec) -> actions::ActionTriggerSpec {
    match t {
        ActionTriggerSpec::Periodic { frequency, scheduling } => {
            actions::ActionTriggerSpec::Periodic { frequency: *frequency, scheduling: scheduling.clone() }
        }
        ActionTriggerSpec::WhileOpen { frequency, scheduling } => {
            actions::ActionTriggerSpec::WhileOpen { frequency: *frequency, scheduling: scheduling.clone() }
        }
        ActionTriggerSpec::Scheduled { schedule_kind, hour, minute, repeat_minutes, days_mask } => {
            actions::ActionTriggerSpec::Scheduled {
                schedule_kind: schedule_kind.clone(),
                hour: *hour,
                minute: *minute,
                repeat_minutes: *repeat_minutes,
                days_mask: *days_mask,
            }
        }
        ActionTriggerSpec::Conditional { variable, condition } => {
            actions::ActionTriggerSpec::Conditional { variable: variable.clone(), condition: condition.clone() }
        }
        ActionTriggerSpec::Event { event } => actions::ActionTriggerSpec::Event { event: event.clone() },
        ActionTriggerSpec::VariableAlarm { variable, condition } => {
            actions::ActionTriggerSpec::VariableAlarm { variable: variable.clone(), condition: condition.clone() }
        }
        ActionTriggerSpec::AlarmGroup { group_id, group_name, condition } => actions::ActionTriggerSpec::AlarmGroup {
            group_id: *group_id,
            group_name: group_name.clone(),
            condition: condition.clone(),
        },
    }
}

pub(super) fn map_native_operation(op: &NativeActionOp) -> actions::NativeOperation {
    match op {
        NativeActionOp::BitSet { variable } => actions::NativeOperation::BitSet { variable: variable.clone() },
        NativeActionOp::BitReset { variable } => actions::NativeOperation::BitReset { variable: variable.clone() },
        NativeActionOp::BitToggle { variable } => actions::NativeOperation::BitToggle { variable: variable.clone() },
        NativeActionOp::BitMomentaryOn { variable } => {
            actions::NativeOperation::BitMomentaryOn { variable: variable.clone() }
        }
        NativeActionOp::BitMomentaryOff { variable } => {
            actions::NativeOperation::BitMomentaryOff { variable: variable.clone() }
        }
        NativeActionOp::WordSet { variable, value } => {
            actions::NativeOperation::WordSet { variable: variable.clone(), value: value.clone() }
        }
        NativeActionOp::WordAdd { variable, value } => {
            actions::NativeOperation::WordAdd { variable: variable.clone(), value: value.clone() }
        }
        NativeActionOp::WordSubtract { variable, value } => {
            actions::NativeOperation::WordSubtract { variable: variable.clone(), value: value.clone() }
        }
        NativeActionOp::WordAnd { variable, value } => {
            actions::NativeOperation::WordAnd { variable: variable.clone(), value: value.clone() }
        }
        NativeActionOp::WordOr { variable, value } => {
            actions::NativeOperation::WordOr { variable: variable.clone(), value: value.clone() }
        }
        NativeActionOp::WordXor { variable, value } => {
            actions::NativeOperation::WordXor { variable: variable.clone(), value: value.clone() }
        }
        NativeActionOp::StringOverwrite { variable, value } => {
            actions::NativeOperation::StringOverwrite { variable: variable.clone(), value: value.clone() }
        }
        NativeActionOp::StringAdd { variable, value } => {
            actions::NativeOperation::StringAdd { variable: variable.clone(), value: value.clone() }
        }
        NativeActionOp::ChangePanel { panel } => actions::NativeOperation::ChangePanel { panel: panel.clone() },
        NativeActionOp::PreviousPanel => actions::NativeOperation::PreviousPanel,
        NativeActionOp::OpenPopup { popup, x, y } => {
            actions::NativeOperation::OpenPopup { popup: popup.clone(), x: *x, y: *y }
        }
        NativeActionOp::ClosePopup { popup } => actions::NativeOperation::ClosePopup { popup: popup.clone() },
        NativeActionOp::PlaySound { file, repeat } => {
            actions::NativeOperation::PlaySound { file: file.clone(), repeat: *repeat }
        }
        NativeActionOp::StopSound => actions::NativeOperation::StopSound,
        NativeActionOp::Beep => actions::NativeOperation::Beep,
        NativeActionOp::Login => actions::NativeOperation::Login,
        NativeActionOp::Logout => actions::NativeOperation::Logout,
        NativeActionOp::LockInput => actions::NativeOperation::LockInput,
        NativeActionOp::UnlockInput => actions::NativeOperation::UnlockInput,
        NativeActionOp::RestartRuntime => actions::NativeOperation::RestartRuntime,
        NativeActionOp::ExitRuntime => actions::NativeOperation::ExitRuntime,
        NativeActionOp::Configuration => actions::NativeOperation::Configuration,
        NativeActionOp::EventLog => actions::NativeOperation::EventLog,
        NativeActionOp::OpenAlarmPanel => actions::NativeOperation::OpenAlarmPanel,
        NativeActionOp::ControllerStart => actions::NativeOperation::ControllerStart,
        NativeActionOp::ControllerStop => actions::NativeOperation::ControllerStop,
        NativeActionOp::BacklightColor { color } => actions::NativeOperation::BacklightColor { color: *color },
        NativeActionOp::SetLanguage { language } => {
            actions::NativeOperation::SetLanguage { language: language.clone() }
        }
        NativeActionOp::SetSystemLanguage { language } => {
            actions::NativeOperation::SetSystemLanguage { language: language.clone() }
        }
        NativeActionOp::Delay { ms } => actions::NativeOperation::Delay { ms: ms.clone() },
        NativeActionOp::AlarmSummary { operation, alarm_summary, jump_value } => {
            actions::NativeOperation::AlarmSummary {
                operation: operation.clone(),
                alarm_summary: alarm_summary.clone(),
                jump_value: jump_value.clone(),
            }
        }
        NativeActionOp::Script { script: src, compiled } => {
            actions::NativeOperation::Script { script: src.clone(), compiled: compiled.clone() }
        }
        NativeActionOp::Decision { condition, if_true, if_false } => actions::NativeOperation::Decision {
            condition: condition.clone(),
            if_true: if_true.iter().map(map_native_operation).collect(),
            if_false: if_false.iter().map(map_native_operation).collect(),
        },
        NativeActionOp::Other { kind, name, exprs, strings } => actions::NativeOperation::Other {
            kind: *kind,
            name: name.clone(),
            exprs: exprs.clone(),
            strings: strings.clone(),
        },
    }
}

pub(super) fn map_native_action_edit_op(op: &ActionEditOp) -> actions::NativeActionEditOp {
    match op {
        ActionEditOp::AddGlobal { trigger, interlock, description, operations } => {
            actions::NativeActionEditOp::AddGlobal {
                trigger: map_action_trigger(trigger),
                interlock: interlock.clone(),
                description: description.clone(),
                operations: operations.iter().map(map_native_operation).collect(),
            }
        }
        ActionEditOp::UpdateGlobal { index, trigger, interlock, description, operations } => {
            actions::NativeActionEditOp::UpdateGlobal {
                index: *index,
                trigger: trigger.as_ref().map(map_action_trigger),
                interlock: interlock.clone(),
                description: description.clone(),
                operations: operations.as_ref().map(|v| v.iter().map(map_native_operation).collect()),
            }
        }
        ActionEditOp::DeleteGlobal { index } => actions::NativeActionEditOp::DeleteGlobal { index: *index },
        ActionEditOp::AddPanelAction { group, panel, trigger, interlock, description, operations } => {
            actions::NativeActionEditOp::AddPanelAction {
                group: group.clone(),
                panel: panel.clone(),
                trigger: map_action_trigger(trigger),
                interlock: interlock.clone(),
                description: description.clone(),
                operations: operations.iter().map(map_native_operation).collect(),
            }
        }
        ActionEditOp::UpdatePanelAction { group, panel, index, trigger, interlock, description, operations } => {
            actions::NativeActionEditOp::UpdatePanelAction {
                group: group.clone(),
                panel: panel.clone(),
                index: *index,
                trigger: trigger.as_ref().map(map_action_trigger),
                interlock: interlock.clone(),
                description: description.clone(),
                operations: operations.as_ref().map(|v| v.iter().map(map_native_operation).collect()),
            }
        }
        ActionEditOp::DeletePanelAction { group, panel, index } => actions::NativeActionEditOp::DeletePanelAction {
            group: group.clone(),
            panel: panel.clone(),
            index: *index,
        },
    }
}

fn map_script_msg(m: script::Message) -> ScriptCompilerMessage {
    ScriptCompilerMessage { code: m.code, line: m.line, column: m.column, message: m.message }
}

impl Vd63Backend {
    pub(super) fn run_vdz_scripts(&self, req: &VdzScriptsRequest) -> VijeoResult<VdzScriptsResult> {
        self.require(Capability::OfflineActions)?;
        let mut notes = vec![
            "Vijeo-Designer 6.3 has no standalone User Functions / Script Library subsystem in .SwxCF (supports_user_functions=false); all scripts reside inside action 0x5A operations.".to_owned(),
        ];
        match req.op {
            VdzScriptsOp::List => {
                check_vdz_or_swx_input("path", &req.path)?;
                let mut cfb = self.open_vdz_or_swx(&req.path)?;
                let names = swx::target_names(&mut cfb).unwrap_or_default();
                let k = target_index(&names, req.target.as_deref())?;
                let entries = script::list_target_scripts(&mut cfb, k)
                    .map_err(|e| VijeoError::Internal(format!("list_target_scripts failed: {e}")))?;
                let scripts = entries
                    .into_iter()
                    .map(|e| TargetScriptEntryInfo {
                        scope: match e.scope {
                            script::ScriptScope::GlobalAction => TargetScriptScope::GlobalAction,
                            script::ScriptScope::PanelAction => TargetScriptScope::PanelAction,
                            script::ScriptScope::Switch => TargetScriptScope::Switch,
                        },
                        location: e.location,
                        panel: e.panel,
                        action_index: e.action_index,
                        trigger: e.trigger,
                        source: e.source,
                        compiled: e.compiled,
                        has_compiled_java: e.has_compiled_java,
                    })
                    .collect();
                Ok(VdzScriptsResult {
                    path: req.path.clone(),
                    written: false,
                    target: names[k].clone(),
                    op: req.op,
                    supports_user_functions: script::SUPPORTS_USER_FUNCTIONS,
                    scripts,
                    validation: None,
                    recompile: None,
                    notes,
                })
            }
            VdzScriptsOp::Validate => {
                check_vdz_or_swx_input("path", &req.path)?;
                if !script::is_available(&self.inst.frame_dir) {
                    return Err(VijeoError::Unsupported {
                        capability: Capability::ScriptLint,
                        version: self.inst.product_version.to_string(),
                        reason: format!(
                            "ScriptEngine.dll not found in {}; script validation requires a local Vijeo-Designer 6.3 installation",
                            self.inst.frame_dir.display()
                        ),
                    });
                }
                let mut cfb = self.open_vdz_or_swx(&req.path)?;
                let names = swx::target_names(&mut cfb).unwrap_or_default();
                let k = target_index(&names, req.target.as_deref())?;
                let val = script::validate_target_scripts(&mut cfb, k, &self.inst.frame_dir)
                    .map_err(|e| VijeoError::Internal(format!("validate_target_scripts failed: {e}")))?;
                let validation = TargetScriptValidationInfo {
                    target: val.target,
                    total: val.total,
                    ok_count: val.ok_count,
                    error_count: val.error_count,
                    entries: val
                        .entries
                        .into_iter()
                        .map(|e| ScriptValidationEntryInfo {
                            location: e.location,
                            ok: e.ok,
                            errors: e.errors.into_iter().map(map_script_msg).collect(),
                            warnings: e.warnings.into_iter().map(map_script_msg).collect(),
                        })
                        .collect(),
                };
                Ok(VdzScriptsResult {
                    path: req.path.clone(),
                    written: false,
                    target: names[k].clone(),
                    op: req.op,
                    supports_user_functions: script::SUPPORTS_USER_FUNCTIONS,
                    scripts: Vec::new(),
                    validation: Some(validation),
                    recompile: None,
                    notes,
                })
            }
            VdzScriptsOp::Recompile => {
                check_vdz_input("path", &req.path)?;
                if !script::is_available(&self.inst.frame_dir) {
                    return Err(VijeoError::Unsupported {
                        capability: Capability::ScriptLint,
                        version: self.inst.product_version.to_string(),
                        reason: format!(
                            "ScriptEngine.dll not found in {}; script recompilation requires a local Vijeo-Designer 6.3 installation",
                            self.inst.frame_dir.display()
                        ),
                    });
                }
                let (dest, prep_notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
                notes.extend(prep_notes);
                let mut cfb = self.swx_cache.open_vdz(&req.path)?;
                let names = swx::target_names(&mut cfb).unwrap_or_default();
                let k = target_index(&names, req.target.as_deref())?;
                let out = script::recompile_target_scripts(&mut cfb, k, &self.inst.frame_dir, req.dry_run)
                    .map_err(|e| VijeoError::invalid("recompile", e))?;
                let written = if req.dry_run {
                    notes.push("dry_run: nothing was written".into());
                    false
                } else if out.streams_updated > 0 || req.save_as.is_some() {
                    self.write_modified_vdz(&req.path, &dest, cfb)?;
                    true
                } else {
                    notes.push("all scripts were already up to date; no file changes required".into());
                    false
                };
                let recompile = RecompileOutcomeInfo {
                    target: out.target,
                    scripts_checked: out.scripts_checked,
                    scripts_updated: out.scripts_updated,
                    streams_updated: out.streams_updated,
                    changes: out.changes,
                };
                Ok(VdzScriptsResult {
                    path: dest,
                    written,
                    target: names[k].clone(),
                    op: req.op,
                    supports_user_functions: script::SUPPORTS_USER_FUNCTIONS,
                    scripts: Vec::new(),
                    validation: None,
                    recompile: Some(recompile),
                    notes,
                })
            }
        }
    }
}

// ============================================================================
// P2 #3: Resource Libraries (`vdz_subsystems` + `vdz_resource_edit`)
// ============================================================================

pub(super) fn map_resource_summary(src: subsystems::ResourceLibrarySummary) -> ResourceLibrarySummary {
    let map_text_state = |s: subsystems::TextResourceState| TextResourceState {
        index: s.index,
        row_id: s.row_id,
        value: s.value,
        label_id: s.label_id,
        text: s.text,
        localized_texts: s.localized_texts,
        font: s.font,
    };
    let map_color_state = |s: subsystems::ColorResourceState| ColorResourceState {
        index: s.index,
        row_id: s.row_id,
        foreground_color: s.foreground_color,
        background_color: s.background_color,
        text_color: s.text_color,
        color_3d: s.color_3d,
        frame_color: s.frame_color,
        plate_color: s.plate_color,
        fore_color: s.fore_color,
        back_color: s.back_color,
        blink: s.blink,
        pattern: s.pattern,
    };
    let map_image_state = |s: subsystems::ImageResourceState| ImageResourceState {
        index: s.index,
        row_id: s.row_id,
        value: s.value,
        bitmap_key: s.bitmap_key,
        bitmap_id: s.bitmap_id,
        derived_bitmap_ids: s.derived_bitmap_ids,
        original_path: s.original_path,
        blink: s.blink,
    };
    ResourceLibrarySummary {
        default_font: src.default_font,
        text_resources: src
            .text_resources
            .into_iter()
            .map(|r| TextResourceInfo {
                name: r.name,
                object_support: r.object_support,
                dynamic_type: r.dynamic_type,
                default_row: r.default_row.map(map_text_state),
                named_rows: r.named_rows.into_iter().map(map_text_state).collect(),
                states: r.states.into_iter().map(map_text_state).collect(),
            })
            .collect(),
        color_resources: src
            .color_resources
            .into_iter()
            .map(|r| ColorResourceInfo {
                name: r.name,
                object_support: r.object_support,
                default_row: r.default_row.map(map_color_state),
                named_rows: r.named_rows.into_iter().map(map_color_state).collect(),
                states: r.states.into_iter().map(map_color_state).collect(),
            })
            .collect(),
        image_resources: src
            .image_resources
            .into_iter()
            .map(|r| ImageResourceInfo {
                name: r.name,
                object_support: r.object_support,
                dynamic_type: r.dynamic_type,
                use_transparent_color: r.use_transparent_color,
                transparent_color: r.transparent_color,
                default_row: r.default_row.map(map_image_state),
                named_rows: r.named_rows.into_iter().map(map_image_state).collect(),
                states: r.states.into_iter().map(map_image_state).collect(),
            })
            .collect(),
        font_resources: src
            .font_resources
            .into_iter()
            .map(|f| FontResourceInfo { name: f.name, lang_id: f.lang_id })
            .collect(),
        managed_bitmaps: src
            .managed_bitmaps
            .into_iter()
            .map(|b| ManagedBitmapInfo {
                key: b.key,
                primary_id: b.primary_id,
                original_path: b.original_path,
                image_type: b.image_type,
                width: b.width,
                height: b.height,
                ref_count: b.ref_count,
            })
            .collect(),
    }
}

fn map_text_state_input(s: &TextStateInputSpec) -> subsystems::TextStateInput {
    subsystems::TextStateInput {
        value: s.value.clone(),
        text: s.text.clone(),
        localized_texts: s.localized_texts.clone(),
        font: s.font.clone(),
    }
}

fn map_color_state_input(s: &ColorStateInputSpec) -> subsystems::ColorStateInput {
    subsystems::ColorStateInput {
        foreground_color: s.foreground_color,
        background_color: s.background_color,
        frame_color: s.frame_color,
        color_3d: s.color_3d,
        blink: s.blink,
        pattern: s.pattern,
    }
}

fn map_image_source(src: &ImageSourceSpec, field: &str) -> VijeoResult<subsystems::ImageSource> {
    match src {
        ImageSourceSpec::Empty => Ok(subsystems::ImageSource::Empty),
        ImageSourceSpec::ExistingBitmapId { id } => Ok(subsystems::ImageSource::ExistingBitmapId(*id)),
        ImageSourceSpec::ExistingBitmapKey { key } => Ok(subsystems::ImageSource::ExistingBitmapKey(key.clone())),
        ImageSourceSpec::ImportFile { path } => Ok(subsystems::ImageSource::ImportFile(path.clone())),
        ImageSourceSpec::ImportBase64 { label, base64 } => {
            let bytes = decode_base64(base64, field)?;
            Ok(subsystems::ImageSource::ImportBytes { label: label.clone(), bytes })
        }
    }
}

fn map_image_state_input(s: &ImageStateInputSpec, field: &str) -> VijeoResult<subsystems::ImageStateInput> {
    Ok(subsystems::ImageStateInput {
        value: s.value.clone(),
        image: map_image_source(&s.image, field)?,
        blink: s.blink,
    })
}

pub(super) fn apply_resource_edit_ops_on_cfb(
    cfb: &mut Cfb,
    target_index: usize,
    ops: &[ResourceEditOp],
    field_prefix: &str,
) -> VijeoResult<Vec<String>> {
    if ops.is_empty() {
        return Err(VijeoError::invalid(field_prefix, "operations is empty"));
    }
    let mut changes = Vec::with_capacity(ops.len());
    for (idx, op) in ops.iter().enumerate() {
        let f = format!("{field_prefix}[{idx}]");
        match op {
            ResourceEditOp::AddText { name, states, default_font } => {
                let mapped: Vec<_> = states.iter().map(map_text_state_input).collect();
                let info = subsystems::add_text_resource(cfb, target_index, name, &mapped, default_font.as_deref())?;
                changes.push(format!("add_text '{}' ({} state(s))", info.name, info.states.len()));
            }
            ResourceEditOp::EditText { name, new_name, state_ops } => {
                let edit = subsystems::TextResourceEdit {
                    new_name: new_name.clone(),
                    state_ops: state_ops
                        .iter()
                        .map(|so| match so {
                            TextResourceStateOpSpec::Add { state } => {
                                subsystems::TextResourceStateOp::Add(map_text_state_input(state))
                            }
                            TextResourceStateOpSpec::Set { index, state } => {
                                subsystems::TextResourceStateOp::Set {
                                    index: *index,
                                    state: map_text_state_input(state),
                                }
                            }
                            TextResourceStateOpSpec::SetDefault { state } => {
                                subsystems::TextResourceStateOp::SetDefault(map_text_state_input(state))
                            }
                            TextResourceStateOpSpec::Remove { index } => {
                                subsystems::TextResourceStateOp::Remove { index: *index }
                            }
                        })
                        .collect(),
                };
                let info = subsystems::edit_text_resource(cfb, target_index, name, &edit)?;
                changes.push(format!("edit_text '{}' ({} state(s))", info.name, info.states.len()));
            }
            ResourceEditOp::DeleteText { name } => {
                let removed = subsystems::delete_text_resource(cfb, target_index, name)?;
                if !removed {
                    return Err(VijeoError::invalid(&f, format!("text resource '{name}' not found")));
                }
                changes.push(format!("delete_text '{name}'"));
            }
            ResourceEditOp::AddColor { name, states } => {
                let mapped: Vec<_> = states.iter().map(map_color_state_input).collect();
                let info = subsystems::add_color_resource(cfb, target_index, name, &mapped)?;
                changes.push(format!("add_color '{}' ({} state(s))", info.name, info.states.len()));
            }
            ResourceEditOp::EditColor { name, new_name, state_ops } => {
                let edit = subsystems::ColorResourceEdit {
                    new_name: new_name.clone(),
                    state_ops: state_ops
                        .iter()
                        .map(|so| match so {
                            ColorResourceStateOpSpec::Add { state } => {
                                subsystems::ColorResourceStateOp::Add(map_color_state_input(state))
                            }
                            ColorResourceStateOpSpec::Set { index, state } => {
                                subsystems::ColorResourceStateOp::Set {
                                    index: *index,
                                    state: map_color_state_input(state),
                                }
                            }
                            ColorResourceStateOpSpec::SetDefault { state } => {
                                subsystems::ColorResourceStateOp::SetDefault(map_color_state_input(state))
                            }
                            ColorResourceStateOpSpec::Remove { index } => {
                                subsystems::ColorResourceStateOp::Remove { index: *index }
                            }
                        })
                        .collect(),
                };
                let info = subsystems::edit_color_resource(cfb, target_index, name, &edit)?;
                changes.push(format!("edit_color '{}' ({} state(s))", info.name, info.states.len()));
            }
            ResourceEditOp::DeleteColor { name } => {
                let removed = subsystems::delete_color_resource(cfb, target_index, name)?;
                if !removed {
                    return Err(VijeoError::invalid(&f, format!("color resource '{name}' not found")));
                }
                changes.push(format!("delete_color '{name}'"));
            }
            ResourceEditOp::AddImage { name, states, transparent_color } => {
                let mut mapped = Vec::with_capacity(states.len());
                for (si, st) in states.iter().enumerate() {
                    mapped.push(map_image_state_input(st, &format!("{f}.states[{si}]"))?);
                }
                let info = subsystems::add_image_resource(cfb, target_index, name, &mapped, *transparent_color)?;
                changes.push(format!("add_image '{}' ({} state(s))", info.name, info.states.len()));
            }
            ResourceEditOp::EditImage { name, new_name, use_transparent_color, transparent_color, state_ops } => {
                let mut mapped_ops = Vec::with_capacity(state_ops.len());
                for (si, so) in state_ops.iter().enumerate() {
                    let sf = format!("{f}.state_ops[{si}]");
                    mapped_ops.push(match so {
                        ImageResourceStateOpSpec::Add { state } => {
                            subsystems::ImageResourceStateOp::Add(map_image_state_input(state, &sf)?)
                        }
                        ImageResourceStateOpSpec::Set { index, state } => subsystems::ImageResourceStateOp::Set {
                            index: *index,
                            state: map_image_state_input(state, &sf)?,
                        },
                        ImageResourceStateOpSpec::SetDefault { state } => {
                            subsystems::ImageResourceStateOp::SetDefault(map_image_state_input(state, &sf)?)
                        }
                        ImageResourceStateOpSpec::Remove { index } => {
                            subsystems::ImageResourceStateOp::Remove { index: *index }
                        }
                    });
                }
                let edit = subsystems::ImageResourceEdit {
                    new_name: new_name.clone(),
                    use_transparent_color: *use_transparent_color,
                    transparent_color: *transparent_color,
                    state_ops: mapped_ops,
                };
                let info = subsystems::edit_image_resource(cfb, target_index, name, &edit)?;
                changes.push(format!("edit_image '{}' ({} state(s))", info.name, info.states.len()));
            }
            ResourceEditOp::DeleteImage { name } => {
                let removed = subsystems::delete_image_resource(cfb, target_index, name)?;
                if !removed {
                    return Err(VijeoError::invalid(&f, format!("image resource '{name}' not found")));
                }
                changes.push(format!("delete_image '{name}'"));
            }
        }
    }
    Ok(changes)
}

impl Vd63Backend {
    pub(super) fn run_vdz_resource_edit(&self, req: &VdzResourceEditRequest) -> VijeoResult<VdzResourceEditResult> {
        self.require(Capability::OfflineSubsystems)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let changes = apply_resource_edit_ops_on_cfb(&mut cfb, k, &req.operations, "operations")?;
        let resources = map_resource_summary(subsystems::list_resources(&mut cfb, k)?);
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        Ok(VdzResourceEditResult {
            path: dest,
            written,
            target: names[k].clone(),
            changes,
            resources,
            notes,
        })
    }
}

// ============================================================================
// P2 #4: Offline Toolchest (`vdz_toolchest` + `panel_insert` -> `toolchest_part`)
// ============================================================================

pub(super) fn resolve_toolchest_roots(explicit: &[PathBuf], frame_dir: Option<&Path>) -> Vec<PathBuf> {
    if !explicit.is_empty() {
        return explicit.to_vec();
    }
    let mut roots = panel_ops::default_toolchest_dirs();
    if let Some(fd) = frame_dir {
        let tc = fd.join("Toolchest");
        if tc.is_dir() && !roots.iter().any(|r| r.eq_ignore_ascii_case(&tc)) {
            roots.insert(0, tc);
        }
    }
    roots
}

trait PathEqIgnoreAsciiCase {
    fn eq_ignore_ascii_case(&self, other: &Path) -> bool;
}

impl PathEqIgnoreAsciiCase for PathBuf {
    fn eq_ignore_ascii_case(&self, other: &Path) -> bool {
        self.to_string_lossy().eq_ignore_ascii_case(&other.to_string_lossy())
    }
}

pub(super) fn resolve_toolchest_part(roots: &[PathBuf], query: &str, field: &str) -> VijeoResult<PathBuf> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err(VijeoError::invalid(field, "toolchest part query/path cannot be empty"));
    }
    let direct = PathBuf::from(trimmed);
    // Accept direct addressable `<archive>#<stream>`, `<archive>::<stream>`, or existing file path.
    if trimmed.contains('#') || trimmed.contains("::") || direct.is_file() {
        return Ok(direct);
    }
    if let Some((archive_part, _)) = trimmed.rsplit_once('\\') {
        if Path::new(archive_part).join("TCParts.tcp").is_file() {
            return Ok(direct);
        }
    }
    if roots.is_empty() {
        return Err(VijeoError::invalid(
            field,
            format!("no Toolchest directories found on disk to resolve '{trimmed}' (pass an explicit part_path or roots)"),
        ));
    }
    panel_ops::resolve_toolchest_part_path(roots, trimmed)
}

fn map_tc_kind(k: panel_ops::ToolchestPartKind) -> ToolchestPartKindInfo {
    match k {
        panel_ops::ToolchestPartKind::SmartObject => ToolchestPartKindInfo::SmartObject,
        panel_ops::ToolchestPartKind::Object => ToolchestPartKindInfo::Object,
        panel_ops::ToolchestPartKind::Image => ToolchestPartKindInfo::Image,
        panel_ops::ToolchestPartKind::Panel => ToolchestPartKindInfo::Panel,
        panel_ops::ToolchestPartKind::Legacy => ToolchestPartKindInfo::Legacy,
        panel_ops::ToolchestPartKind::Unknown => ToolchestPartKindInfo::Unknown,
    }
}

fn map_tc_node(n: panel_ops::ToolchestWidgetNode) -> ToolchestWidgetNodeInfo {
    ToolchestWidgetNodeInfo {
        name: n.name,
        kind: n.kind,
        guid: n.guid,
        class_version: n.class_version,
        rect: n.rect,
        width: n.width,
        height: n.height,
        texts: n.texts,
        has_embedded_image: n.has_embedded_image,
        children: n.children.into_iter().map(map_tc_node).collect(),
    }
}

fn map_tc_param(p: panel_ops::ToolchestBindableParam) -> ToolchestBindableParamInfo {
    ToolchestBindableParamInfo {
        id: p.id,
        label: p.label,
        param_type: p.param_type,
        default_value: p.default_value,
        required: p.required,
        disabled_by_default: p.disabled_by_default,
        combo_options: p.combo_options,
        limits: p.limits,
    }
}

impl Vd63Backend {
    pub(super) fn run_vdz_toolchest(&self, req: &VdzToolchestRequest) -> VijeoResult<VdzToolchestResult> {
        self.require(Capability::OfflineSubsystems)?;
        let frame_dir = (!self.inst.frame_dir.as_os_str().is_empty()).then_some(self.inst.frame_dir.as_path());
        let roots = resolve_toolchest_roots(&req.roots, frame_dir);
        let mut notes = Vec::new();
        match req.op {
            VdzToolchestOp::List => {
                if roots.is_empty() {
                    notes.push("No Vijeo-Designer 6.3 Toolchest directories were found on this machine.".into());
                    return Ok(VdzToolchestResult {
                        op: req.op,
                        roots_searched: roots,
                        total: Some(0),
                        returned: Some(0),
                        truncated: Some(false),
                        parts: Vec::new(),
                        part: None,
                        notes,
                    });
                }
                let all = panel_ops::list_toolchest_parts(&roots, req.filter.as_deref(), req.category.as_deref())?;
                let total = all.len();
                let offset = req.offset.unwrap_or(0).min(total);
                let default_limit = if req.filter.is_none() && req.category.is_none() { Some(100) } else { None };
                let limit = req.limit.or(default_limit);
                let slice: Vec<_> = match limit {
                    Some(lim) => all.into_iter().skip(offset).take(lim).collect(),
                    None => all.into_iter().skip(offset).collect(),
                };
                let returned = slice.len();
                let truncated = offset + returned < total;
                if truncated {
                    notes.push(format!(
                        "Showing {returned} of {total} Toolchest parts (offset={offset}); pass `category`, `filter`, or `limit`/`offset` to narrow results."
                    ));
                }
                let parts = slice
                    .into_iter()
                    .map(|e| ToolchestPartEntryInfo {
                        id: e.id,
                        name: e.name,
                        description: e.description,
                        category: e.category,
                        stream_name: e.stream_name,
                        archive_path: e.archive_path,
                        part_path: e.part_path,
                        kind: map_tc_kind(e.kind),
                        width: e.width,
                        height: e.height,
                        size: e.size,
                    })
                    .collect();
                Ok(VdzToolchestResult {
                    op: req.op,
                    roots_searched: roots,
                    total: Some(total),
                    returned: Some(returned),
                    truncated: Some(truncated),
                    parts,
                    part: None,
                    notes,
                })
            }
            VdzToolchestOp::Inspect => {
                let query = req
                    .part_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| VijeoError::invalid("part_path", "`part_path` is required for op='inspect'"))?;
                let resolved = resolve_toolchest_part(&roots, query, "part_path")?;
                let info = panel_ops::inspect_toolchest_part(&resolved)?;
                let part = ToolchestPartInspection {
                    id: info.id,
                    name: info.name,
                    description: info.description,
                    category: info.category,
                    stream_name: info.stream_name,
                    archive_path: info.archive_path,
                    part_path: info.part_path,
                    kind: map_tc_kind(info.kind),
                    size: info.size,
                    width: info.width,
                    height: info.height,
                    anchor: info.anchor,
                    insertable_offline: info.insertable_offline,
                    offline_notes: info.offline_notes,
                    objects: info.objects.into_iter().map(map_tc_node).collect(),
                    smart_object: info.smart_object.map(|so| ToolchestSmartObjectDetails {
                        item_id: so.item_id,
                        description: so.description,
                        item_version: so.item_version,
                        base_class: so.base_class,
                        min_width: so.min_width,
                        min_height: so.min_height,
                        max_width: so.max_width,
                        max_height: so.max_height,
                        properties: so.properties.into_iter().map(map_tc_param).collect(),
                    }),
                    bindable_params: info.bindable_params.into_iter().map(map_tc_param).collect(),
                    texts: info.texts,
                    bitmaps: info
                        .bitmaps
                        .into_iter()
                        .map(|b| ToolchestBitmapDetails {
                            owner: b.owner,
                            format: b.format,
                            byte_len: b.byte_len,
                            original_path: b.original_path,
                            width: b.width,
                            height: b.height,
                        })
                        .collect(),
                };
                Ok(VdzToolchestResult {
                    op: req.op,
                    roots_searched: roots,
                    total: None,
                    returned: None,
                    truncated: None,
                    parts: Vec::new(),
                    part: Some(part),
                    notes,
                })
            }
        }
    }
}

/// Builds merged bindings (`properties` overlaid with `bindings`) for offline Toolchest insertion.
pub(super) fn merge_toolchest_bindings(
    properties: &BTreeMap<String, String>,
    bindings: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut merged = properties.clone();
    for (k, v) in bindings {
        merged.insert(k.clone(), v.clone());
    }
    merged
}

// ============================================================================
// P2 #5a: DataFiles (`vdz_data_files` + `VdzBatchStep::DataFiles`)
// ============================================================================

fn map_df_category(c: DataFileCategoryDto) -> peripherals::DataFileCategory {
    match c {
        DataFileCategoryDto::Sound => peripherals::DataFileCategory::Sound,
        DataFileCategoryDto::Text => peripherals::DataFileCategory::Text,
        DataFileCategoryDto::Video => peripherals::DataFileCategory::Video,
        DataFileCategoryDto::Browser => peripherals::DataFileCategory::Browser,
        DataFileCategoryDto::Fep => peripherals::DataFileCategory::Fep,
    }
}

fn map_df_download_to(d: DataFileDownloadToDto) -> peripherals::DataFileDownloadTo {
    match d {
        DataFileDownloadToDto::MainDrive => peripherals::DataFileDownloadTo::MainDrive,
        DataFileDownloadToDto::SecondaryDrive => peripherals::DataFileDownloadTo::SecondaryDrive,
        DataFileDownloadToDto::OptionalDrive => peripherals::DataFileDownloadTo::OptionalDrive,
    }
}

pub(super) struct DataFilesStepOutput {
    pub inventory: Option<serde_json::Value>,
    pub mutation: Option<serde_json::Value>,
    pub properties: Option<serde_json::Value>,
    pub data_ops: Vec<vdz::DataFileOp>,
    pub summary: String,
    pub mutated: bool,
}

fn encode_utf16le_with_bom(text: &str) -> Vec<u8> {
    let body = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let mut out = Vec::with_capacity(2 + body.len() * 2);
    out.extend_from_slice(&[0xFF, 0xFE]);
    for unit in body.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// Executes a `DataFilesSpec` on an in-memory CFB (used by both `vdz_data_files` and `vdz_batch`).
pub(super) fn apply_data_files_on_cfb(
    cfb: &mut Cfb,
    target_index: usize,
    spec: &DataFilesSpec,
    field_prefix: &str,
) -> VijeoResult<DataFilesStepOutput> {
    match spec.op {
        DataFilesOp::List => {
            let inv = peripherals::list_data_files_from_cfb(cfb, target_index)?;
            let summary = format!("data_files (list): {} entry(ies)", inv.entries.len());
            let val = serde_json::to_value(inv).map_err(|e| VijeoError::Internal(e.to_string()))?;
            Ok(DataFilesStepOutput {
                inventory: Some(val),
                mutation: None,
                properties: None,
                data_ops: Vec::new(),
                summary,
                mutated: false,
            })
        }
        DataFilesOp::Add => {
            let cat = spec
                .category
                .map(map_df_category)
                .ok_or_else(|| VijeoError::invalid(format!("{field_prefix}.category"), "`category` is required for op='add'"))?;
            let alias = spec
                .alias
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| VijeoError::invalid(format!("{field_prefix}.alias"), "`alias` is required for op='add'"))?;
            let bytes = if let Some(b64) = spec.content_base64.as_deref() {
                Some(decode_base64(b64, &format!("{field_prefix}.content_base64"))?)
            } else {
                spec.content_text.as_deref().map(|t| {
                    if cat == peripherals::DataFileCategory::Text {
                        encode_utf16le_with_bom(t)
                    } else {
                        t.as_bytes().to_vec()
                    }
                })
            };
            let add_req = peripherals::AddDataFileRequest {
                category: cat,
                alias: alias.to_owned(),
                file_name: spec.file_name.clone(),
                source_path: spec.source_path.clone(),
                bytes,
                data_file_path: spec.data_file_path.clone(),
                download_to: spec.download_to.map(map_df_download_to),
                overwrite: spec.replace_existing,
            };
            let (outcome, ops) = peripherals::add_data_file_in_cfb(cfb, target_index, &add_req)?;
            let summary = format!(
                "data_files (add {:?}): alias='{}' ({} in category, {} zip op(s))",
                outcome.category,
                outcome.alias,
                outcome.total_in_category,
                ops.len()
            );
            let val = serde_json::to_value(outcome).map_err(|e| VijeoError::Internal(e.to_string()))?;
            Ok(DataFilesStepOutput {
                inventory: None,
                mutation: Some(val),
                properties: None,
                data_ops: ops,
                summary,
                mutated: true,
            })
        }
        DataFilesOp::Delete => {
            let cat = spec
                .category
                .map(map_df_category)
                .ok_or_else(|| VijeoError::invalid(format!("{field_prefix}.category"), "`category` is required for op='delete'"))?;
            let alias = spec
                .alias
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| VijeoError::invalid(format!("{field_prefix}.alias"), "`alias` is required for op='delete'"))?;
            let (outcome, ops) = peripherals::delete_data_file_in_cfb(cfb, target_index, cat, alias)?;
            let summary = format!(
                "data_files (delete {:?}): alias='{}' ({} remaining)",
                outcome.category, outcome.alias, outcome.total_in_category
            );
            let val = serde_json::to_value(outcome).map_err(|e| VijeoError::Internal(e.to_string()))?;
            Ok(DataFilesStepOutput {
                inventory: None,
                mutation: Some(val),
                properties: None,
                data_ops: ops,
                summary,
                mutated: true,
            })
        }
        DataFilesOp::EditProperties => {
            let edits = peripherals::DataFilesPropertiesEdits {
                download_to: spec.download_to.map(map_df_download_to),
                browser_folder_path: spec.browser_folder_path.clone(),
                fep_folder_path: spec.fep_folder_path.clone(),
            };
            let props = peripherals::edit_data_files_properties(cfb, target_index, &edits)?;
            let summary = format!("data_files (edit_properties): download_to={:?}", props.download_to);
            let val = serde_json::to_value(props).map_err(|e| VijeoError::Internal(e.to_string()))?;
            Ok(DataFilesStepOutput {
                inventory: None,
                mutation: None,
                properties: Some(val),
                data_ops: Vec::new(),
                summary,
                mutated: true,
            })
        }
    }
}

/// Coalesces a sequence of `DataFileOp`s so later operations on the same normalized ZIP path override earlier ones.
pub(super) fn coalesce_data_ops(ops: &[vdz::DataFileOp]) -> Vec<vdz::DataFileOp> {
    let norm = |s: &str| s.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase();
    let mut order: Vec<String> = Vec::new();
    let mut map: BTreeMap<String, vdz::DataFileOp> = BTreeMap::new();
    for op in ops {
        let key = match op {
            vdz::DataFileOp::Put { zip_path, .. } | vdz::DataFileOp::Remove { zip_path } => norm(zip_path),
        };
        if !map.contains_key(&key) {
            order.push(key.clone());
        }
        map.insert(key, op.clone());
    }
    order.into_iter().filter_map(|k| map.remove(&k)).collect()
}

impl Vd63Backend {
    pub(super) fn run_vdz_data_files(&self, req: &VdzDataFilesRequest) -> VijeoResult<VdzDataFilesResult> {
        self.require(Capability::OfflineSubsystems)?;
        if req.spec.op == DataFilesOp::List {
            check_vdz_or_swx_input("path", &req.path)?;
            let mut cfb = self.open_vdz_or_swx(&req.path)?;
            let names = swx::target_names(&mut cfb).unwrap_or_default();
            let k = target_index(&names, req.target.as_deref())?;
            let inv = peripherals::list_data_files(&req.path, k)?;
            let inventory = serde_json::to_value(inv).map_err(|e| VijeoError::Internal(e.to_string()))?;
            return Ok(VdzDataFilesResult {
                path: req.path.clone(),
                written: false,
                target: names[k].clone(),
                op: req.spec.op,
                inventory: Some(inventory),
                mutation: None,
                properties: None,
                notes: Vec::new(),
            });
        }
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let out = apply_data_files_on_cfb(&mut cfb, k, &req.spec, "data_files")?;
        let written = if req.dry_run || !out.mutated {
            if req.dry_run {
                notes.push("dry_run: nothing was written".into());
            }
            false
        } else {
            let final_ops = coalesce_data_ops(&out.data_ops);
            self.write_modified_vdz_with_data_files(&req.path, &dest, cfb, &final_ops)?;
            true
        };
        Ok(VdzDataFilesResult {
            path: dest,
            written,
            target: names[k].clone(),
            op: req.spec.op,
            inventory: out.inventory,
            mutation: out.mutation,
            properties: out.properties,
            notes,
        })
    }
}

// ============================================================================
// P2 #5b: FunctionKeys & IlluminatedSwitches (`vdz_function_keys` + `VdzBatchStep::FunctionKeys`)
// ============================================================================

fn map_fk_mods(m: FunctionKeyModifiersDto) -> peripherals::FunctionKeyModifiers {
    peripherals::FunctionKeyModifiers { shift: m.shift, ctrl: m.ctrl, alt: m.alt }
}

fn map_fk_cond(c: FunctionKeyConditionDto) -> peripherals::FunctionKeyOperationCondition {
    match c {
        FunctionKeyConditionDto::WhenTouch => peripherals::FunctionKeyOperationCondition::WhenTouch,
        FunctionKeyConditionDto::WhileTouch => peripherals::FunctionKeyOperationCondition::WhileTouch,
        FunctionKeyConditionDto::WhenRelease => peripherals::FunctionKeyOperationCondition::WhenRelease,
    }
}

fn map_fk_action(a: &FunctionKeyActionDto) -> peripherals::FunctionKeyActionSpec {
    match a {
        FunctionKeyActionDto::BitSet { variable } => {
            peripherals::FunctionKeyActionSpec::BitSet { variable: variable.clone() }
        }
        FunctionKeyActionDto::BitReset { variable } => {
            peripherals::FunctionKeyActionSpec::BitReset { variable: variable.clone() }
        }
        FunctionKeyActionDto::BitToggle { variable } => {
            peripherals::FunctionKeyActionSpec::BitToggle { variable: variable.clone() }
        }
        FunctionKeyActionDto::BitMomentaryOn { variable } => {
            peripherals::FunctionKeyActionSpec::BitMomentaryOn { variable: variable.clone() }
        }
        FunctionKeyActionDto::BitMomentaryOff { variable } => {
            peripherals::FunctionKeyActionSpec::BitMomentaryOff { variable: variable.clone() }
        }
        FunctionKeyActionDto::WordSet { variable, value } => {
            peripherals::FunctionKeyActionSpec::WordSet { variable: variable.clone(), value: value.clone() }
        }
        FunctionKeyActionDto::WordAdd { variable, value } => {
            peripherals::FunctionKeyActionSpec::WordAdd { variable: variable.clone(), value: value.clone() }
        }
        FunctionKeyActionDto::WordSubtract { variable, value } => {
            peripherals::FunctionKeyActionSpec::WordSubtract { variable: variable.clone(), value: value.clone() }
        }
        FunctionKeyActionDto::ChangePanel { panel_id } => {
            peripherals::FunctionKeyActionSpec::ChangePanel { panel_id: panel_id.clone() }
        }
        FunctionKeyActionDto::PreviousPanel => peripherals::FunctionKeyActionSpec::PreviousPanel,
        FunctionKeyActionDto::PopupOpenCentered { panel_id } => {
            peripherals::FunctionKeyActionSpec::PopupOpenCentered { panel_id: panel_id.clone() }
        }
        FunctionKeyActionDto::PopupClose { panel_id } => {
            peripherals::FunctionKeyActionSpec::PopupClose { panel_id: panel_id.clone() }
        }
        FunctionKeyActionDto::Configuration => peripherals::FunctionKeyActionSpec::Configuration,
        FunctionKeyActionDto::Script { source, compiled } => {
            peripherals::FunctionKeyActionSpec::Script { source: source.clone(), compiled: compiled.clone() }
        }
        FunctionKeyActionDto::Other { kind, exprs, strings } => peripherals::FunctionKeyActionSpec::Other {
            kind: *kind,
            exprs: exprs.clone(),
            strings: strings.clone(),
        },
    }
}

fn map_lamp_mode(m: LampModeDto) -> peripherals::LampMode {
    match m {
        LampModeDto::AlarmGroup => peripherals::LampMode::AlarmGroup,
        LampModeDto::Static => peripherals::LampMode::Static,
        LampModeDto::Variable => peripherals::LampMode::Variable,
    }
}

fn map_lamp_color(c: LampColorDto) -> peripherals::LampColor {
    match c {
        LampColorDto::Red => peripherals::LampColor::Red,
        LampColorDto::Yellow => peripherals::LampColor::Yellow,
        LampColorDto::Green => peripherals::LampColor::Green,
        LampColorDto::Blue => peripherals::LampColor::Blue,
        LampColorDto::Orange => peripherals::LampColor::Orange,
        LampColorDto::White => peripherals::LampColor::White,
        LampColorDto::Off => peripherals::LampColor::Off,
    }
}

fn map_lamp_blink(b: LampBlinkDto) -> peripherals::LampBlink {
    match b {
        LampBlinkDto::None => peripherals::LampBlink::None,
        LampBlinkDto::Fast => peripherals::LampBlink::Fast,
        LampBlinkDto::Mid => peripherals::LampBlink::Mid,
        LampBlinkDto::Slow => peripherals::LampBlink::Slow,
    }
}

fn map_lamp_state(s: IlluminatedSwitchLampStateDto) -> peripherals::IlluminatedSwitchLampState {
    let color = s.color.map(map_lamp_color);
    let blink = s.blink.map(map_lamp_blink);
    peripherals::IlluminatedSwitchLampState {
        enabled: s.enabled,
        color_raw: color.map(peripherals::LampColor::to_raw).unwrap_or(s.color_raw),
        color,
        blink_raw: blink.map(peripherals::LampBlink::to_raw).unwrap_or(s.blink_raw),
        blink,
        dim: s.dim,
    }
}

fn map_alarm_switch_op(op: AlarmSwitchOperationDto) -> peripherals::AlarmSwitchOperation {
    match op {
        AlarmSwitchOperationDto::AlarmCursorOn => peripherals::AlarmSwitchOperation::AlarmCursorOn,
        AlarmSwitchOperationDto::AlarmCursorOff => peripherals::AlarmSwitchOperation::AlarmCursorOff,
        AlarmSwitchOperationDto::AlarmCursorUp => peripherals::AlarmSwitchOperation::AlarmCursorUp,
        AlarmSwitchOperationDto::AlarmCursorDown => peripherals::AlarmSwitchOperation::AlarmCursorDown,
        AlarmSwitchOperationDto::AlarmPageUp => peripherals::AlarmSwitchOperation::AlarmPageUp,
        AlarmSwitchOperationDto::AlarmPageDown => peripherals::AlarmSwitchOperation::AlarmPageDown,
        AlarmSwitchOperationDto::AlarmJump => peripherals::AlarmSwitchOperation::AlarmJump,
        AlarmSwitchOperationDto::AlarmMoveTop => peripherals::AlarmSwitchOperation::AlarmMoveTop,
        AlarmSwitchOperationDto::AlarmMoveBottom => peripherals::AlarmSwitchOperation::AlarmMoveBottom,
        AlarmSwitchOperationDto::AlarmShowAction => peripherals::AlarmSwitchOperation::AlarmShowAction,
        AlarmSwitchOperationDto::AlarmAck => peripherals::AlarmSwitchOperation::AlarmAck,
        AlarmSwitchOperationDto::AlarmClear => peripherals::AlarmSwitchOperation::AlarmClear,
        AlarmSwitchOperationDto::AlarmAckAll => peripherals::AlarmSwitchOperation::AlarmAckAll,
        AlarmSwitchOperationDto::AlarmClearAll => peripherals::AlarmSwitchOperation::AlarmClearAll,
        AlarmSwitchOperationDto::AlarmDelete => peripherals::AlarmSwitchOperation::AlarmDelete,
        AlarmSwitchOperationDto::AlarmDeleteAll => peripherals::AlarmSwitchOperation::AlarmDeleteAll,
    }
}

fn parse_fk_id(raw: &str, field: &str) -> VijeoResult<peripherals::FunctionKeyId> {
    peripherals::FunctionKeyId::parse(raw)
        .ok_or_else(|| VijeoError::invalid(field, format!("unknown function key '{raw}' (expected F1..F17, F19..F26, System, Print, or numeric code)")))
}

pub(super) struct FunctionKeysStepOutput {
    pub function_keys: Option<serde_json::Value>,
    pub edited_key: Option<serde_json::Value>,
    pub illuminated_switches: Option<serde_json::Value>,
    pub edited_illuminated: Option<serde_json::Value>,
    pub summary: String,
    pub mutated: bool,
}

pub(super) fn apply_function_keys_on_cfb(
    cfb: &mut Cfb,
    target_index: usize,
    spec: &FunctionKeysSpec,
    field_prefix: &str,
) -> VijeoResult<FunctionKeysStepOutput> {
    match spec.op {
        FunctionKeysOp::List => {
            let rep = peripherals::list_function_keys(cfb, target_index)?;
            let summary = format!("function_keys (list): {} key(s)", rep.keys.len());
            let val = serde_json::to_value(rep).map_err(|e| VijeoError::Internal(e.to_string()))?;
            Ok(FunctionKeysStepOutput {
                function_keys: Some(val),
                edited_key: None,
                illuminated_switches: None,
                edited_illuminated: None,
                summary,
                mutated: false,
            })
        }
        FunctionKeysOp::EditKey => {
            let key_str = spec
                .key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| VijeoError::invalid(format!("{field_prefix}.key"), "`key` is required for op='edit_key'"))?;
            let key = parse_fk_id(key_str, &format!("{field_prefix}.key"))?;
            let states = spec.states.as_ref().map(|lists| {
                lists
                    .iter()
                    .map(|l| {
                        let cond = map_fk_cond(l.condition);
                        peripherals::FunctionKeyActionList {
                            condition_raw: cond.to_raw(),
                            condition: Some(cond),
                            actions: l.actions.iter().map(map_fk_action).collect(),
                        }
                    })
                    .collect()
            });
            let edit = peripherals::FunctionKeyEdit {
                key,
                modifiers: map_fk_mods(spec.modifiers),
                remove: spec.remove,
                states,
                interlock_enabled: spec.interlock_enabled,
                interlock_expr: spec.interlock_expr.clone(),
                security_group_id: spec.security_group_id.clone(),
                hold_delay_enabled: spec.hold_delay_enabled,
                hold_delay: spec.hold_delay,
            };
            let entry = peripherals::edit_function_key(cfb, target_index, &edit)?;
            let action = if spec.remove { "removed" } else { "updated" };
            let summary = format!("function_keys (edit_key {:?}): {action}", entry.key);
            let val = serde_json::to_value(entry).map_err(|e| VijeoError::Internal(e.to_string()))?;
            Ok(FunctionKeysStepOutput {
                function_keys: None,
                edited_key: Some(val),
                illuminated_switches: None,
                edited_illuminated: None,
                summary,
                mutated: true,
            })
        }
        FunctionKeysOp::ListIlluminated => {
            let rep = peripherals::list_illuminated_switches(cfb, target_index)?;
            let summary = format!("function_keys (list_illuminated): {} switch(es)", rep.switches.len());
            let val = serde_json::to_value(rep).map_err(|e| VijeoError::Internal(e.to_string()))?;
            Ok(FunctionKeysStepOutput {
                function_keys: None,
                edited_key: None,
                illuminated_switches: Some(val),
                edited_illuminated: None,
                summary,
                mutated: false,
            })
        }
        FunctionKeysOp::EditIlluminated => {
            let switch_no = spec.switch_no.ok_or_else(|| {
                VijeoError::invalid(
                    format!("{field_prefix}.switch_no"),
                    "`switch_no` (1..=5) is required for op='edit_illuminated'",
                )
            })?;
            let linked_key = match spec.linked_key.as_deref() {
                Some(s) => Some(parse_fk_id(s, &format!("{field_prefix}.linked_key"))?),
                None => None,
            };
            let edit = peripherals::IlluminatedSwitchEdit {
                lamp_enabled: spec.lamp_enabled,
                lamp_mode: spec.lamp_mode.map(map_lamp_mode),
                alarm_group_id: spec.alarm_group_id,
                alarm_group_name: spec.alarm_group_name.clone(),
                static_lamp: spec.static_lamp.map(map_lamp_state),
                variable_on_lamp: spec.variable_on_lamp.map(map_lamp_state),
                variable_off_lamp: spec.variable_off_lamp.map(map_lamp_state),
                lamp_variable_expr: spec.lamp_variable_expr.clone(),
                switch_enabled: spec.switch_enabled,
                link_to_function_key: spec.link_to_function_key,
                linked_key,
                linked_key_modifiers: spec.linked_key_modifiers.map(map_fk_mods),
                change_panel_id: spec.change_panel_id,
                change_panel_name: spec.change_panel_name.clone(),
                alarm_operation: spec.alarm_operation.map(map_alarm_switch_op),
                alarm_summary_name: spec.alarm_summary_name.clone(),
            };
            let info = peripherals::edit_illuminated_switch(cfb, target_index, switch_no, &edit)?;
            let summary = format!("function_keys (edit_illuminated switch #{switch_no})");
            let val = serde_json::to_value(info).map_err(|e| VijeoError::Internal(e.to_string()))?;
            Ok(FunctionKeysStepOutput {
                function_keys: None,
                edited_key: None,
                illuminated_switches: None,
                edited_illuminated: Some(val),
                summary,
                mutated: true,
            })
        }
    }
}

impl Vd63Backend {
    pub(super) fn run_vdz_function_keys(&self, req: &VdzFunctionKeysRequest) -> VijeoResult<VdzFunctionKeysResult> {
        self.require(Capability::OfflineSubsystems)?;
        let is_read = matches!(req.spec.op, FunctionKeysOp::List | FunctionKeysOp::ListIlluminated);
        if is_read {
            check_vdz_or_swx_input("path", &req.path)?;
            let mut cfb = self.open_vdz_or_swx(&req.path)?;
            let names = swx::target_names(&mut cfb).unwrap_or_default();
            let k = target_index(&names, req.target.as_deref())?;
            let out = apply_function_keys_on_cfb(&mut cfb, k, &req.spec, "function_keys")?;
            return Ok(VdzFunctionKeysResult {
                path: req.path.clone(),
                written: false,
                target: names[k].clone(),
                op: req.spec.op,
                function_keys: out.function_keys,
                edited_key: out.edited_key,
                illuminated_switches: out.illuminated_switches,
                edited_illuminated: out.edited_illuminated,
                notes: Vec::new(),
            });
        }
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let out = apply_function_keys_on_cfb(&mut cfb, k, &req.spec, "function_keys")?;
        let written = if req.dry_run || !out.mutated {
            if req.dry_run {
                notes.push("dry_run: nothing was written".into());
            }
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            true
        };
        Ok(VdzFunctionKeysResult {
            path: dest,
            written,
            target: names[k].clone(),
            op: req.spec.op,
            function_keys: out.function_keys,
            edited_key: out.edited_key,
            illuminated_switches: out.illuminated_switches,
            edited_illuminated: out.edited_illuminated,
            notes,
        })
    }
}

// ============================================================================
// P2 #5c: Target Peripherals (`vdz_peripherals` + `VdzBatchStep::Peripherals`)
// ============================================================================

fn map_brightness_mode(m: BacklightBrightnessModeDto) -> peripherals::BacklightBrightnessMode {
    match m {
        BacklightBrightnessModeDto::Standard => peripherals::BacklightBrightnessMode::Standard,
        BacklightBrightnessModeDto::ExtendedDimming => peripherals::BacklightBrightnessMode::ExtendedDimming,
    }
}

fn map_usb_lang(l: UsbKeyboardLanguageDto) -> peripherals::UsbKeyboardLanguage {
    match l {
        UsbKeyboardLanguageDto::English => peripherals::UsbKeyboardLanguage::English,
        UsbKeyboardLanguageDto::Japanese => peripherals::UsbKeyboardLanguage::Japanese,
        UsbKeyboardLanguageDto::French => peripherals::UsbKeyboardLanguage::French,
        UsbKeyboardLanguageDto::German => peripherals::UsbKeyboardLanguage::German,
        UsbKeyboardLanguageDto::Italian => peripherals::UsbKeyboardLanguage::Italian,
        UsbKeyboardLanguageDto::Spanish => peripherals::UsbKeyboardLanguage::Spanish,
        UsbKeyboardLanguageDto::SimplifiedChinese => peripherals::UsbKeyboardLanguage::SimplifiedChinese,
        UsbKeyboardLanguageDto::Portuguese => peripherals::UsbKeyboardLanguage::Portuguese,
        UsbKeyboardLanguageDto::TraditionalChinese => peripherals::UsbKeyboardLanguage::TraditionalChinese,
    }
}

fn map_dst_adj(a: DstAdjustmentTypeDto) -> peripherals::DstAdjustmentType {
    match a {
        DstAdjustmentTypeDto::Rule => peripherals::DstAdjustmentType::Rule,
        DstAdjustmentTypeDto::Date => peripherals::DstAdjustmentType::Date,
    }
}

fn map_dst_week(w: DstWeekRuleDto) -> peripherals::DstWeekRule {
    match w {
        DstWeekRuleDto::First => peripherals::DstWeekRule::First,
        DstWeekRuleDto::Second => peripherals::DstWeekRule::Second,
        DstWeekRuleDto::Third => peripherals::DstWeekRule::Third,
        DstWeekRuleDto::Fourth => peripherals::DstWeekRule::Fourth,
        DstWeekRuleDto::Last => peripherals::DstWeekRule::Last,
    }
}

fn map_dst_rule(d: &DstRuleConfigDto) -> peripherals::DstRuleConfig {
    let adj = d.adjustment_type.map(map_dst_adj);
    let br = d.begin_rule.map(map_dst_week);
    let er = d.end_rule.map(map_dst_week);
    peripherals::DstRuleConfig {
        adjustment_type_raw: adj.map(peripherals::DstAdjustmentType::to_raw).unwrap_or(d.adjustment_type_raw),
        adjustment_type: adj,
        begin_rule_raw: br.map(peripherals::DstWeekRule::to_raw).unwrap_or(d.begin_rule_raw),
        begin_rule: br,
        begin_day_of_week: d.begin_day_of_week,
        begin_day: d.begin_day,
        begin_month: d.begin_month,
        begin_hour: d.begin_hour,
        begin_minute: d.begin_minute,
        end_rule_raw: er.map(peripherals::DstWeekRule::to_raw).unwrap_or(d.end_rule_raw),
        end_rule: er,
        end_day_of_week: d.end_day_of_week,
        end_day: d.end_day,
        end_month: d.end_month,
        end_hour: d.end_hour,
        end_minute: d.end_minute,
        dst_bias_raw: if d.dst_bias_raw != 0 { d.dst_bias_raw } else { -d.amount_of_time_min },
        amount_of_time_min: d.amount_of_time_min,
    }
}

fn map_bl_tz_edits(e: &BacklightTimeZoneEditsDto) -> peripherals::BacklightTimeZoneEdits {
    peripherals::BacklightTimeZoneEdits {
        backlight_saver_enabled: e.backlight_saver_enabled,
        backlight_timeout_minutes: e.backlight_timeout_minutes,
        backlight_color_control_enabled: e.backlight_color_control_enabled,
        backlight_color_expression: e.backlight_color_expression.clone(),
        backlight_brightness_mode: e.backlight_brightness_mode.map(map_brightness_mode),
        timezone_bias_minutes: e.timezone_bias_minutes,
        timezone_display_text: e.timezone_display_text.clone(),
        auto_adjust_clock: e.auto_adjust_clock,
        dst: e.dst.as_ref().map(map_dst_rule),
        usb_keyboard_enabled: e.usb_keyboard_enabled,
        usb_keyboard_language: e.usb_keyboard_language.map(map_usb_lang),
        usb_mouse_enabled: e.usb_mouse_enabled,
        usb_mouse_auto_hide_sec: e.usb_mouse_auto_hide_sec,
        panel_touch_enabled: e.panel_touch_enabled,
    }
}

fn map_email_edits(e: &EmailConfigEditsDto) -> peripherals::EmailConfigEdits {
    peripherals::EmailConfigEdits {
        enabled: e.enabled,
        selected_server_id: e.selected_server_id,
        servers: e.servers.as_ref().map(|list| {
            list.iter()
                .map(|s| peripherals::EmailServerConfig {
                    server_id: s.server_id,
                    address: s.address.clone(),
                    port: s.port,
                    auth_enabled: s.auth_enabled,
                    username: s.username.clone(),
                    password: s.password.clone(),
                    sender_name: s.sender_name.clone(),
                    reply_address: s.reply_address.clone(),
                    retry_count: s.retry_count,
                    time_before_retry: s.time_before_retry,
                    is_selected: s.is_selected,
                })
                .collect()
        }),
        groups: e.groups.as_ref().map(|list| {
            list.iter()
                .map(|g| peripherals::EmailGroupConfig {
                    email_id: g.email_id,
                    server_id: g.server_id,
                    alias_name: g.alias_name.clone(),
                    email_address: g.email_address.clone(),
                })
                .collect()
        }),
    }
}

fn map_printer_edits(e: &PrinterConfigEditsDto) -> peripherals::PrinterConfigEdits {
    peripherals::PrinterConfigEdits {
        enabled: e.enabled,
        printer_type: e.printer_type.map(|t| match t {
            PrinterTypeDto::EpsonEscp => peripherals::PrinterType::EpsonEscp,
            PrinterTypeDto::Text => peripherals::PrinterType::Text,
            PrinterTypeDto::Pcl => peripherals::PrinterType::Pcl,
            PrinterTypeDto::Epson4 => peripherals::PrinterType::Epson4,
            PrinterTypeDto::Epson6 => peripherals::PrinterType::Epson6,
            PrinterTypeDto::WinDefault => peripherals::PrinterType::WinDefault,
            PrinterTypeDto::HpPcl3 => peripherals::PrinterType::HpPcl3,
        }),
        port: e.port.clone(),
        baud_rate: e.baud_rate,
        data_length: e.data_length,
        parity: e.parity.map(|p| match p {
            PrinterParityDto::None => peripherals::PrinterParity::None,
            PrinterParityDto::Odd => peripherals::PrinterParity::Odd,
            PrinterParityDto::Even => peripherals::PrinterParity::Even,
            PrinterParityDto::Mark => peripherals::PrinterParity::Mark,
            PrinterParityDto::Space => peripherals::PrinterParity::Space,
        }),
        stop_bits: e.stop_bits.map(|s| match s {
            PrinterStopBitsDto::One => peripherals::PrinterStopBits::One,
            PrinterStopBitsDto::OnePointFive => peripherals::PrinterStopBits::OnePointFive,
            PrinterStopBitsDto::Two => peripherals::PrinterStopBits::Two,
        }),
        flow_control: e.flow_control.map(|f| match f {
            PrinterFlowControlDto::DtrDsr => peripherals::PrinterFlowControl::DtrDsr,
            PrinterFlowControlDto::XonXoff => peripherals::PrinterFlowControl::XonXoff,
            PrinterFlowControlDto::RtsCts => peripherals::PrinterFlowControl::RtsCts,
            PrinterFlowControlDto::None => peripherals::PrinterFlowControl::None,
            PrinterFlowControlDto::DtrCts => peripherals::PrinterFlowControl::DtrCts,
        }),
        ip_address: e.ip_address.clone(),
        port_number: e.port_number,
        timeout: e.timeout,
        host_name: e.host_name.clone(),
        user_name: e.user_name.clone(),
        printer_name: e.printer_name.clone(),
        printer_uri: e.printer_uri.clone(),
        orientation: e.orientation.map(|o| match o {
            PaperOrientationDto::Portrait => peripherals::PaperOrientation::Portrait,
            PaperOrientationDto::Landscape => peripherals::PaperOrientation::Landscape,
        }),
        paper_size: e.paper_size.map(|s| match s {
            PaperSizeDto::A4 => peripherals::PaperSize::A4,
            PaperSizeDto::Letter => peripherals::PaperSize::Letter,
        }),
        width: e.width,
        height: e.height,
        top_margin: e.top_margin,
        bottom_margin: e.bottom_margin,
        transmit_delay: e.transmit_delay,
    }
}

pub(super) struct PeripheralsStepOutput {
    pub backlight_timezone: serde_json::Value,
    pub email: serde_json::Value,
    pub printer: serde_json::Value,
    pub forms: serde_json::Value,
    pub changes: Vec<String>,
    pub summary: String,
    pub mutated: bool,
}

pub(super) fn apply_peripherals_on_cfb(
    cfb: &mut Cfb,
    target_index: usize,
    spec: &PeripheralsSpec,
    field_prefix: &str,
) -> VijeoResult<PeripheralsStepOutput> {
    let mut changes = Vec::new();
    let mutated = match spec.op {
        PeripheralsOp::Read => false,
        PeripheralsOp::Edit => {
            if spec.backlight_timezone.is_none() && spec.email.is_none() && spec.printer.is_none() {
                return Err(VijeoError::invalid(
                    field_prefix,
                    "op='edit' requires at least one of `backlight_timezone`, `email`, or `printer`",
                ));
            }
            if let Some(ref bl) = spec.backlight_timezone {
                peripherals::edit_backlight_timezone(cfb, target_index, &map_bl_tz_edits(bl))?;
                changes.push("updated backlight_timezone".into());
            }
            if let Some(ref em) = spec.email {
                peripherals::edit_email_config(cfb, target_index, &map_email_edits(em))?;
                changes.push("updated email".into());
            }
            if let Some(ref pr) = spec.printer {
                peripherals::edit_printer_config(cfb, target_index, &map_printer_edits(pr))?;
                changes.push("updated printer".into());
            }
            true
        }
    };
    let rep = peripherals::read_target_peripherals(cfb, target_index)?;
    let backlight_timezone =
        serde_json::to_value(rep.backlight_timezone).map_err(|e| VijeoError::Internal(e.to_string()))?;
    let email = serde_json::to_value(rep.email).map_err(|e| VijeoError::Internal(e.to_string()))?;
    let printer = serde_json::to_value(rep.printer).map_err(|e| VijeoError::Internal(e.to_string()))?;
    let forms = serde_json::to_value(rep.forms).map_err(|e| VijeoError::Internal(e.to_string()))?;
    let summary = if mutated {
        format!("peripherals (edit): {}", changes.join(", "))
    } else {
        "peripherals (read): backlight_timezone, email, printer, forms".into()
    };
    Ok(PeripheralsStepOutput { backlight_timezone, email, printer, forms, changes, summary, mutated })
}

impl Vd63Backend {
    pub(super) fn run_vdz_peripherals(&self, req: &VdzPeripheralsRequest) -> VijeoResult<VdzPeripheralsResult> {
        self.require(Capability::OfflineSubsystems)?;
        if req.spec.op == PeripheralsOp::Read {
            check_vdz_or_swx_input("path", &req.path)?;
            let mut cfb = self.open_vdz_or_swx(&req.path)?;
            let names = swx::target_names(&mut cfb).unwrap_or_default();
            let k = target_index(&names, req.target.as_deref())?;
            let out = apply_peripherals_on_cfb(&mut cfb, k, &req.spec, "peripherals")?;
            return Ok(VdzPeripheralsResult {
                path: req.path.clone(),
                written: false,
                target: names[k].clone(),
                op: req.spec.op,
                backlight_timezone: out.backlight_timezone,
                email: out.email,
                printer: out.printer,
                forms: out.forms,
                changes: out.changes,
                notes: Vec::new(),
            });
        }
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let out = apply_peripherals_on_cfb(&mut cfb, k, &req.spec, "peripherals")?;
        let written = if req.dry_run || !out.mutated {
            if req.dry_run {
                notes.push("dry_run: nothing was written".into());
            }
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            true
        };
        Ok(VdzPeripheralsResult {
            path: dest,
            written,
            target: names[k].clone(),
            op: req.spec.op,
            backlight_timezone: out.backlight_timezone,
            email: out.email,
            printer: out.printer,
            forms: out.forms,
            changes: out.changes,
            notes,
        })
    }
}
