//! Panel/popup/folder inspection, CRUD, object editing/insertion, navigation, and SVG/PNG rendering.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::service::RequestContext;
use rmcp::{tool, tool_router, Json, RoleServer};
use vijeo_core::*;

use super::{error_result, ops, paginate, panel_object_matches, VijeoServer};
use crate::server::outputs::*;
use crate::server::params::*;
#[tool_router(router = tools_panels, vis = "pub(super)")]
impl VijeoServer {
    /// Lists screens (base with folders, masters, and popups) directly from a `.vdz` (`path`) or open project (`project`).
    #[tool(title = "List Panels", annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_panel_list(&self, Parameters(p): Parameters<VdzPanelListParams>) -> Result<Json<ScreensOut>, CallToolResult> {
        self.blocking(move |b| {
            let cfg = ops(b.offline_panels(), Capability::OfflinePanels, b)?;
            let sync = p.sync_from_ui.unwrap_or(false);
            let all = match (p.project, &p.path) {
                (Some(id), None) => cfg.project_screens_sync(ProjectId(id), p.target.as_deref(), sync)?,
                (None, Some(path)) => cfg.file_screens(path, p.target.as_deref())?,
                _ => return Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            };
            let group = p.group.as_deref().map(str::to_lowercase);
            let panels: Vec<ScreenInfo> = all
                .into_iter()
                .filter(|s| group.as_deref().is_none_or(|g| s.group.to_lowercase().starts_with(g) || s.group.to_lowercase().contains(g)))
                .collect();
            Ok(ScreensOut { count: panels.len(), panels })
        })
        .await
    }

    /// Reads objects from a base, master, or popup panel directly from a `.vdz` (`path`) or open project's `.SwxCF` (`project`), without using the clipboard. Supports filters (`kind`, `text`) and pagination (`limit`/`offset`).
    #[tool(title = "List Panel Objects", annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_panel_objects(&self, Parameters(p): Parameters<VdzPanelObjectsParams>) -> Result<Json<PanelObjectsOut>, CallToolResult> {
        self.blocking(move |b| {
            let cfg = ops(b.offline_panels(), Capability::OfflinePanels, b)?;
            let res = match (p.project, &p.path) {
                (Some(id), None) => cfg.project_panel_objects_sync(ProjectId(id), p.target.as_deref(), p.group.as_deref(), &p.panel, p.sync_from_ui)?,
                (None, Some(path)) => cfg.file_panel_objects(path, p.target.as_deref(), p.group.as_deref(), &p.panel)?,
                _ => return Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            };
            let filtered_or_paged = p.kind.is_some() || p.text.is_some() || p.limit.is_some() || p.offset.is_some();
            if !filtered_or_paged {
                return Ok(PanelObjectsOut {
                    target: res.target,
                    panel: res.panel,
                    count: res.count,
                    total: None,
                    truncated: None,
                    objects: res.objects,
                    notes: res.notes,
                });
            }
            let kind = p.kind.as_deref().map(str::to_lowercase);
            let text = p.text.as_deref().map(str::to_lowercase);
            let matched: Vec<PanelObject> = res
                .objects
                .into_iter()
                .filter(|obj| panel_object_matches(obj, kind.as_deref(), text.as_deref()))
                .collect();
            let (objects, total, truncated) = paginate(matched, p.offset, p.limit);
            Ok(PanelObjectsOut {
                target: res.target,
                panel: res.panel,
                count: objects.len(),
                total: Some(total),
                truncated: Some(truncated),
                objects,
                notes: res.notes,
            })
        })
        .await
    }

    /// Report of panels and their actions read directly from a `.vdz` (`path`) or open project (`project`), without exporting XML.
    #[tool(title = "Report Panel Actions", annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_panel_report(&self, Parameters(p): Parameters<VdzTargetSourceParams>) -> Result<Json<PanelReportsOut>, CallToolResult> {
        self.blocking(move |b| {
            let cfg = ops(b.offline_panels(), Capability::OfflinePanels, b)?;
            let panels = match (p.project, &p.path) {
                (Some(id), None) => cfg.project_panel_reports_sync(ProjectId(id), p.target.as_deref(), p.sync_from_ui)?,
                (None, Some(path)) => cfg.file_panel_reports(path, p.target.as_deref())?,
                _ => return Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            };
            Ok(PanelReportsOut { count: panels.len(), panels })
        })
        .await
    }

    /// Clones a base, master, or popup panel in a `.vdz` without opening Vijeo (supports `group`, `panel_id`, `master_panel_id`, and `empty: true` on base panels). Use `panel_id_map` (old to new IDs) for native image, switch and panel navigation and `skip_on_open_scripts: true` to omit opening scripts. Java text is unchanged.
    #[tool(title = "Clone Panel (Offline)", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_clone(&self, Parameters(p): Parameters<VdzPanelCloneRequest>) -> Result<Json<VdzPanelCreateResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_panels(), Capability::OfflinePanels, b)?.vdz_panel_clone(&p)).await
    }

    /// Creates a base panel folder in a `.vdz` without opening Vijeo.
    #[tool(title = "Create Panel Folder", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_folder_create(&self, Parameters(p): Parameters<VdzPanelFolderCreateRequest>) -> Result<Json<VdzPanelFolderResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_panels(), Capability::OfflinePanels, b)?.vdz_panel_folder_create(&p)).await
    }

    /// Renames (or repairs a corrupt/empty name on) a base, master, or popup panel folder in a `.vdz` without opening Vijeo. Matches each folder segment by decoded name or storage name (e.g. `Folder0` or `Window\Folder0`) and updates `/Services/NameServer`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Rename Panel Folder", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_folder_rename(&self, Parameters(p): Parameters<VdzPanelFolderRenameRequest>) -> Result<Json<VdzPanelFolderResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_panels(), Capability::OfflinePanels, b)?.vdz_panel_folder_rename(&p)).await
    }

    /// Deletes a panel folder (`Base Panels`, `Master Panels`, or `Popup Windows`) directly in a `.vdz`. Refuses non-empty folders unless `recursive: true`, prevents deleting the last base panel, and checks `PanelID` references unless `force: true`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Delete Panel Folder", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_folder_delete(&self, Parameters(p): Parameters<VdzPanelFolderDeleteRequest>) -> Result<Json<VdzPanelFolderDeleteResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_panels(), Capability::OfflinePanels, b)?.vdz_panel_folder_delete(&p)).await
    }

    /// Reads and/or edits panel `WindowObject` properties (`back_color` `"RRGGBB"`, `description`, `security_group`, `publish_to_webgate` / `publish_to` `"HMIRuntime"`/`"WebGate"`/`"All"`, `panel_id`) directly in a `.vdz`. Omit all edit fields to read current properties without modifying the file. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Edit Panel Properties", annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_panel_props_edit(&self, Parameters(p): Parameters<VdzPanelPropsEditRequest>) -> Result<Json<VdzPanelPropsEditResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_panels(), Capability::OfflinePanels, b)?.vdz_panel_props_edit(&p)).await
    }

    /// Moves a base, master, or popup panel to another folder (or to root when `dest_folder` is omitted/empty) directly in a `.vdz` without changing its `PanelID` or `name_id`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Move Panel to Folder", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_move(&self, Parameters(p): Parameters<VdzPanelMoveRequest>) -> Result<Json<VdzPanelMoveResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_panels(), Capability::OfflinePanels, b)?.vdz_panel_move(&p)).await
    }

    /// Imports a whole base panel or popup window (including all objects, remapped `LangManagerData` strings & fonts, embedded `BitmapManager` images, and destination variable OID resolution with missing-variable warnings) from another `.vdz` or `.SwxCF` (`from_vdz` + `from_panel`) directly into a `.vdz`. Supports `name`, `folder`, `replace`, `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Import Panel from Another VDZ", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_import(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzPanelImportRequest>) -> Result<Json<VdzPanelImportResult>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| ops(b.offline_panels(), Capability::OfflinePanels, b)?.vdz_panel_import(&p)).await
    }

    /// Edits a popup window's geometry (`width`, `height`, `top`, `left`) and display properties (`mode` `"Persistent"`/`"PanelOnly"`, `always_on_top`, `window_style` `"None"`/`"FrameOnly"`/`"FrameWithTitleBar"`, `lock_out_base_panel`, `description`) directly in a `.vdz` (`PageListProperties`). Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Edit Popup Window Properties", annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_popup_window_edit(&self, Parameters(p): Parameters<VdzPopupWindowEditRequest>) -> Result<Json<VdzPopupWindowEditResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_panels(), Capability::OfflinePanels, b)?.vdz_popup_window_edit(&p)).await
    }

    /// Renders a panel (base, popup, or master) from a `.vdz`/`.SwxCF` (`path`) or open project (`project`) to SVG 1.1 (and optionally PNG via `save_png` or `include_image: true`), detecting out-of-bounds or overlapping objects (`layout_issues`). With `save_svg`, `save_png`, or `include_image: true`, omits SVG from the JSON unless `include_svg: true`.
    #[tool(
        title = "Render Panel to SVG/PNG",
        output_schema = rmcp::handler::server::tool::schema_for_output::<VdzPanelRenderResult>(),
        annotations(read_only_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn vdz_panel_render(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzPanelRenderParams>) -> Result<CallToolResult, CallToolResult> {
        let Json(mut res) = self
            .blocking_with_progress(ctx, move |b| {
                let cfg = ops(b.offline_panels(), Capability::OfflineRender, b)?;
                match (p.project, &p.path) {
                    (Some(id), None) => cfg.render_project_panel(ProjectId(id), &p.options, p.sync_from_ui),
                    (None, Some(path)) => cfg.render_file_panel(path, &p.options),
                    _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
                }
            })
            .await?;
        let png_base64 = res.png_base64.take();
        let value = serde_json::to_value(&res)
            .map_err(|e| error_result(&VijeoError::Internal(format!("failed to serialize result: {e}"))))?;
        let json = serde_json::to_string(&value)
            .map_err(|e| error_result(&VijeoError::Internal(format!("failed to serialize result: {e}"))))?;
        let mut content = vec![ContentBlock::text(json)];
        if let Some(b64) = png_base64 {
            content.push(ContentBlock::image(b64, "image/png"));
        }
        let mut out = CallToolResult::success(content);
        out.structured_content = Some(value);
        Ok(out)
    }

    /// Opens a panel (base, popup, or master/model) of the project in the Vijeo window (like double-clicking in the Navigator) so the user can
    /// view or edit it. Does not modify the project.
    #[tool(title = "Open Panel in Vijeo IDE", annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn project_goto(&self, Parameters(p): Parameters<GotoParams>) -> Result<Json<GotoOut>, CallToolResult> {
        self.blocking(move |b| {
            Ok(GotoOut {
                opened: ops(b.targets(), Capability::PanelOpen, b)?.open_panel_in_group(
                    ProjectId(p.project),
                    &p.target,
                    p.group.as_deref(),
                    &p.panel,
                )?,
            })
        })
        .await
    }

    /// Creates an empty base panel (`kind: "base"`, default), a new popup window (`kind: "popup"`, with empty inner `Panel1`), or an empty master panel (`kind: "master"`, offline `path` mode) offline in a `.vdz` (`path`, with `folder`/`save_as`/`overwrite`/`dry_run`) or in an open project (`project`).
    #[tool(title = "Create Panel", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn panel_create(&self, Parameters(p): Parameters<PanelCreateParams>) -> Result<Json<PanelCreateOut>, CallToolResult> {
        let offline_only = self.state.profile.is_offline_only();
        self.blocking(move |b| match (p.project, p.path) {
            (Some(id), None) => {
                if offline_only {
                    return Err(VijeoError::Refused("server is running in --offline-only mode: use `path` instead of `project`".into()));
                }
                let target = p.target.as_deref().ok_or_else(|| VijeoError::invalid("target", "required with project"))?;
                let c = ops(b.targets(), Capability::PanelCreate, b)?.create_panel(ProjectId(id), target, p.kind, p.name.as_deref())?;
                Ok(PanelCreateOut {
                    path: c.path,
                    name: c.name,
                    panel_id: c.panel_id,
                    target: Some(target.to_owned()),
                    group: None,
                    vdz_path: None,
                    written: None,
                    notes: Vec::new(),
                })
            }
            (None, Some(path)) => {
                let name = p.name.ok_or_else(|| VijeoError::invalid("name", "required with path"))?;
                let req = VdzPanelCreateRequest {
                    path,
                    target: p.target,
                    kind: p.kind,
                    name,
                    folder: p.folder,
                    save_as: p.save_as,
                    overwrite: p.overwrite,
                    dry_run: p.dry_run,
                };
                let r = ops(b.offline_panels(), Capability::OfflinePanels, b)?.vdz_panel_create(&req)?;
                Ok(PanelCreateOut {
                    path: r.panel_path,
                    name: r.name,
                    panel_id: r.id,
                    target: Some(r.target),
                    group: Some(r.group),
                    vdz_path: Some(r.path),
                    written: Some(r.written),
                    notes: r.notes,
                })
            }
            _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
        })
        .await
    }

    /// Renames a panel or popup window (including multi-panel, 0-panel, and unnamed/corrupt popup windows via `kind: "popup"` and name, `W<id>`, `UniqueNameK`, or `""`) offline in a `.vdz` (`path`, with `save_as`/`overwrite`/`dry_run`) or in an open project (`project`). Its ID does not change.
    #[tool(title = "Rename Panel", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn panel_rename(&self, Parameters(p): Parameters<PanelRenameParams>) -> Result<Json<PanelRenameOut>, CallToolResult> {
        let offline_only = self.state.profile.is_offline_only();
        self.blocking(move |b| match (p.project, p.path) {
            (Some(id), None) => {
                if offline_only {
                    return Err(VijeoError::Refused("server is running in --offline-only mode: use `path` instead of `project`".into()));
                }
                let target = p.target.as_deref().ok_or_else(|| VijeoError::invalid("target", "required with project"))?;
                let r = ops(b.targets(), Capability::PanelManage, b)?.rename_panel(ProjectId(id), target, p.kind, &p.panel, &p.new_name)?;
                Ok(PanelRenameOut {
                    target: r.target,
                    kind: Some(r.kind),
                    group: None,
                    old_path: r.old_path,
                    path: r.path,
                    name: r.name,
                    id: r.id,
                    vdz_path: None,
                    written: None,
                    notes: r.notes,
                })
            }
            (None, Some(path)) => {
                let group = p.group.or_else(|| match p.kind {
                    PanelKind::Popup => Some("Popup Windows".to_owned()),
                    PanelKind::Master => Some("Master Panels".to_owned()),
                    PanelKind::Base => None,
                });
                let kind = (p.kind == PanelKind::Popup && !p.panel.contains('\\') && !p.panel.contains('/'))
                    .then_some(PanelKind::Popup);
                let req = VdzPanelRenameRequest {
                    path,
                    target: p.target,
                    kind,
                    group,
                    panel: p.panel,
                    new_name: p.new_name,
                    save_as: p.save_as,
                    overwrite: p.overwrite,
                    dry_run: p.dry_run,
                };
                let r = ops(b.offline_panels(), Capability::OfflinePanels, b)?.vdz_panel_rename(&req)?;
                Ok(PanelRenameOut {
                    target: r.target,
                    kind: None,
                    group: Some(r.group),
                    old_path: r.old_path,
                    path: r.panel_path,
                    name: r.name,
                    id: r.id,
                    vdz_path: Some(r.path),
                    written: Some(r.written),
                    notes: r.notes,
                })
            }
            _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
        })
        .await
    }

    /// Deletes a panel or popup window offline in a `.vdz` (`path`, with `save_as`/`overwrite`/`dry_run`) or in an open project (`project`). Refuses if references exist unless `force: true`.
    #[tool(title = "Delete Panel", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn panel_delete(&self, Parameters(p): Parameters<PanelDeleteParams>) -> Result<Json<PanelDeleteOut>, CallToolResult> {
        let offline_only = self.state.profile.is_offline_only();
        self.blocking(move |b| match (p.project, p.path) {
            (Some(id), None) => {
                if offline_only {
                    return Err(VijeoError::Refused("server is running in --offline-only mode: use `path` instead of `project`".into()));
                }
                let target = p.target.as_deref().ok_or_else(|| VijeoError::invalid("target", "required with project"))?;
                let r = ops(b.targets(), Capability::PanelManage, b)?.delete_panel(ProjectId(id), target, p.kind, &p.panel, p.force)?;
                Ok(PanelDeleteOut {
                    target: r.target,
                    kind: Some(r.kind),
                    group: None,
                    path: r.path,
                    name: None,
                    id: None,
                    vdz_path: None,
                    written: None,
                    dangling_references: r.dangling_references,
                    notes: r.notes,
                })
            }
            (None, Some(path)) => {
                let group = p.group.or_else(|| match p.kind {
                    PanelKind::Popup => Some("Popup Windows".to_owned()),
                    PanelKind::Master => Some("Master Panels".to_owned()),
                    PanelKind::Base => None,
                });
                let req = VdzPanelDeleteRequest {
                    path,
                    target: p.target,
                    group,
                    panel: p.panel,
                    force: p.force,
                    save_as: p.save_as,
                    overwrite: p.overwrite,
                    dry_run: p.dry_run,
                };
                let r = ops(b.offline_panels(), Capability::OfflinePanels, b)?.vdz_panel_delete(&req)?;
                Ok(PanelDeleteOut {
                    target: r.target,
                    kind: None,
                    group: Some(r.group),
                    path: r.panel_path,
                    name: Some(r.name),
                    id: Some(r.id),
                    vdz_path: Some(r.path),
                    written: Some(r.written),
                    dangling_references: r.dangling_references,
                    notes: r.notes,
                })
            }
            _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
        })
        .await
    }

    /// Edits panel objects (`rename`, `move`, `move_to`, `resize`, `scale`, `set_text`, `replace`, `delete`, `animate`, `remove_animations`, `set_actions`, `set_colors`, `set_properties`, `remap_panel_ids`, `set_master_panel`, and offline z-order/grouping ops: `bring_to_front`, `send_to_back`, `move_forward`, `move_backward`, `group` with `objects` + optional `group_name`, `ungroup`) on base, master/model, or popup panels: offline in a `.vdz` (`path`, with `save_as`/`overwrite`/`dry_run`) or online in an open project (`project`, via Vijeo clipboard). `scale` scales a whole panel or object (including groups recursively, refitting group bounds, and optionally scaling fonts via `scale_fonts: true`). `set_properties` supports fonts (`font`, `font_type`, `font_face`, `font_size`, `font_width`, `font_style`, `font_bold`), text alignment (`text_align`/`h_align`/`v_align`), line styling (`line_width`, `line_style`), touch animation (`touch_*`), direct variable rebinding (`variable`), numeric display formatting (`data_type`, `format`, `whole_digits`, `decimal_digits`, `zero_suppress`, `display_zero`, `digit_grouping`) on `DataDisplay` and `ValueAnimation`, as well as `NativeList`, `Lamp`/`NStateLamp` (`variable`/`bit0..bit4`), `BarGraph`, `Meter`, `TrendGraph` (`channel_1..channel_8`), and SmartObjects without deleting/re-creating objects. Supports `group` and `return_objects`. Example: `{"path":"C:\\p.vdz","panel":"Start","operations":[{"op":"set_properties","object":"NumericDisplay01","properties":{"decimal_digits":"2","whole_digits":"1"}}],"return_objects":false}`.
    #[tool(title = "Edit Panel Objects", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn panel_edit(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<PanelEditParams>) -> Result<Json<PanelChangeOut>, CallToolResult> {
        let offline_only = self.state.profile.is_offline_only();
        self.blocking_with_progress(ctx, move |b| match (p.project, p.path) {
            (Some(id), None) => {
                if offline_only {
                    return Err(VijeoError::Refused("server is running in --offline-only mode: use `path` instead of `project`".into()));
                }
                let target = p.target.ok_or_else(|| VijeoError::invalid("target", "required with project"))?;
                let req = PanelEditRequest {
                    project: ProjectId(id),
                    target,
                    group: p.group,
                    panel: p.panel,
                    operations: p.operations,
                    dry_run: p.dry_run,
                    defer_save: p.defer_save,
                    return_objects: p.return_objects,
                };
                let r = ops(b.panels(), Capability::PanelObjects, b)?.edit(&req)?;
                Ok(PanelChangeOut {
                    target: r.target,
                    group: r.group,
                    panel: r.panel,
                    applied: r.applied,
                    vdz_path: None,
                    written: None,
                    changes: r.changes,
                    objects: r.objects,
                    warnings: r.warnings,
                    validation_diff: None,
                    notes: r.notes,
                })
            }
            (None, Some(path)) => {
                let cfg = ops(b.offline_panels(), Capability::OfflinePanels, b)?;
                let want_validate = p.validate.unwrap_or(false) && !p.dry_run;
                let before = if want_validate {
                    b.offline_analysis().and_then(|a| a.validate_offline(&path, p.target.as_deref()).ok())
                } else {
                    None
                };
                let req = VdzPanelEditRequest {
                    path,
                    target: p.target.clone(),
                    group: p.group,
                    panel: p.panel,
                    operations: p.operations,
                    save_as: p.save_as,
                    overwrite: p.overwrite,
                    dry_run: p.dry_run,
                    return_objects: p.return_objects,
                };
                let r = cfg.vdz_panel_edit(&req)?;
                let validation_diff = if let Some(before_res) = before {
                    if r.written {
                        b.offline_analysis().and_then(|a| a.validate_offline(&r.path, p.target.as_deref()).ok()).and_then(|after_res| {
                            let diff = diff_build_results(&before_res, &after_res);
                            serde_json::to_value(diff).ok()
                        })
                    } else {
                        None
                    }
                } else {
                    None
                };
                Ok(PanelChangeOut {
                    target: r.target,
                    group: Some(r.group),
                    panel: r.panel,
                    applied: r.applied,
                    vdz_path: Some(r.path),
                    written: Some(r.written),
                    changes: r.changes,
                    objects: r.objects,
                    warnings: r.warnings,
                    validation_diff,
                    notes: r.notes,
                })
            }
            _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
        })
        .await
    }

    /// Inserts objects (`create` incl. `message_display`/`image_display` `NativeList` widgets, `from_panel` + `object`, offline `image_path` PNG/JPG/BMP, offline `from_vdz` + `from_panel` cross-VDZ object copy, offline `toolchest_part` with `x`/`y`/optional `width`/`height`/`name`/`bindings`, or with `project`, `toolchest`) into a base, master/model, or popup panel: offline in a `.vdz` (`path`, with `save_as`/`overwrite`/`dry_run`) or online in an open project (`project`, via Vijeo clipboard). Supports `group` and `return_objects`. Example: `{"path":"C:\\p.vdz","panel":"Start","items":[{"create":{"type":"text","text":"Hello"},"x":20,"y":20}],"return_objects":false}`.
    #[tool(title = "Insert Panel Objects", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn panel_insert(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<PanelInsertParams>) -> Result<Json<PanelChangeOut>, CallToolResult> {
        let offline_only = self.state.profile.is_offline_only();
        self.blocking_with_progress(ctx, move |b| match (p.project, p.path) {
            (Some(id), None) => {
                if offline_only {
                    return Err(VijeoError::Refused("server is running in --offline-only mode: use `path` instead of `project`".into()));
                }
                let target = p.target.ok_or_else(|| VijeoError::invalid("target", "required with project"))?;
                let req = PanelInsertRequest {
                    project: ProjectId(id),
                    target,
                    group: p.group,
                    panel: p.panel,
                    items: p.items,
                    defer_save: p.defer_save,
                    return_objects: p.return_objects,
                };
                let r = ops(b.panels(), Capability::PanelObjects, b)?.insert(&req)?;
                Ok(PanelChangeOut {
                    target: r.target,
                    group: r.group,
                    panel: r.panel,
                    applied: r.applied,
                    vdz_path: None,
                    written: None,
                    changes: r.changes,
                    objects: r.objects,
                    warnings: r.warnings,
                    validation_diff: None,
                    notes: r.notes,
                })
            }
            (None, Some(path)) => {
                let cfg = ops(b.offline_panels(), Capability::OfflinePanels, b)?;
                let want_validate = p.validate.unwrap_or(false) && !p.dry_run;
                let before = if want_validate {
                    b.offline_analysis().and_then(|a| a.validate_offline(&path, p.target.as_deref()).ok())
                } else {
                    None
                };
                let req = VdzPanelInsertRequest {
                    path,
                    target: p.target.clone(),
                    group: p.group,
                    panel: p.panel,
                    items: p.items,
                    save_as: p.save_as,
                    overwrite: p.overwrite,
                    dry_run: p.dry_run,
                    return_objects: p.return_objects,
                };
                let r = cfg.vdz_panel_insert(&req)?;
                let validation_diff = if let Some(before_res) = before {
                    if r.written {
                        b.offline_analysis().and_then(|a| a.validate_offline(&r.path, p.target.as_deref()).ok()).and_then(|after_res| {
                            let diff = diff_build_results(&before_res, &after_res);
                            serde_json::to_value(diff).ok()
                        })
                    } else {
                        None
                    }
                } else {
                    None
                };
                Ok(PanelChangeOut {
                    target: r.target,
                    group: Some(r.group),
                    panel: r.panel,
                    applied: r.applied,
                    vdz_path: Some(r.path),
                    written: Some(r.written),
                    changes: r.changes,
                    objects: r.objects,
                    warnings: r.warnings,
                    validation_diff,
                    notes: r.notes,
                })
            }
            _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
        })
        .await
    }
}