//! Offline image import from disk and cross-`.vdz` object / panel import directly on `.SwxCF`.
//!
//! Provides:
//! - [`insert_image_offline`]: imports a local PNG, JPEG, or BMP file into a panel as a Vijeo 6.3
//!   `Image` (`GUID_IMAGE`) widget.
//! - [`copy_objects_from_vdz`]: copies selected objects (or all objects) from a panel in another
//!   `.vdz` / `.SwxCF`, remapping `LangManagerData` string IDs + fonts, embedding `BitmapManager`
//!   images, auto-resolving duplicate object names, applying optional replacements, leniently
//!   resolving variable OIDs against destination `TagDb` (reporting missing variables as warnings
//!   with unresolved `:2.0` placeholders instead of stale/corrupt OIDs), and updating `StatusFlags`.
//! - [`import_panel_from_vdz`]: creates a destination base panel or popup window via
//!   [`crate::screens::create_panel`] / [`crate::screens::create_popup_window`] and populates it
//!   from a panel in another `.vdz` / `.SwxCF`.

use std::collections::{BTreeSet, HashMap};
use std::io::Cursor;
use std::path::Path;

use crate::objects::{Node, PanelObjects};
use crate::screens::{self, CreatedScreen, PopupWindowEditChanges};
use crate::tagdb::TagDb;
use crate::widgets::action::{touch::TouchAnimation, Action, Op};
use crate::widgets::anim::{self, Animation};
use crate::widgets::bargraph::BarGraph;
use crate::widgets::display::DataDisplay;
use crate::widgets::expr::Expr;
use crate::widgets::image::{build_image_node_from_file, Image, ImagePayload, EMF_TAG};
use crate::widgets::lamp::{Lamp, LampSource};
use crate::widgets::meter::Meter;
use crate::widgets::nativelist::NativeList;
use crate::widgets::smartobj::{self, PropValue};
use crate::widgets::switch::Switch;
use crate::widgets::trend::TrendGraph;

use super::clip::free_name;
use super::disk::{collect_all_string_ids, copy_node_lang_strings_from, replace_node_structured_and_raw};
use super::links::resolve_var_link;
use super::status::{
    ObjectIds, collect_panel_var_ids, comp_dir_of, load_tagdb, panel_node, panel_resolve,
    panel_walk, StatusFlags,
};
use super::{Cfb, OfflinePanelInsertResult};

/// Configuration for [`copy_objects_from_vdz`].
#[derive(Debug, Clone)]
pub struct CrossVdzCopyOptions<'a> {
    /// Path to source `.vdz` archive or standalone `.SwxCF` file.
    pub src_vdz_path: &'a Path,
    /// Source target index (0-based).
    pub src_target_index: usize,
    /// Optional source screen group (`"base"`, `"popup"`, `"master"`).
    pub src_group: Option<&'a str>,
    /// Source panel name, path, or ID.
    pub src_panel: &'a str,
    /// Object paths/names to copy from source panel. When empty, copies ALL top-level objects.
    pub object_paths: &'a [String],
    /// Optional `(old, new)` replacements applied to copied texts, expressions, and alarm groups.
    pub replacements: &'a [(String, String)],
    /// Optional `(dx, dy)` pixel offset applied to all copied objects.
    pub offset: Option<(i32, i32)>,
    /// When `true`, validates and computes the result without writing to destination `.SwxCF`.
    pub dry_run: bool,
}

/// Configuration for [`import_panel_from_vdz`].
#[derive(Debug, Clone)]
pub struct CrossVdzPanelImportOptions<'a> {
    /// Path to source `.vdz` archive or standalone `.SwxCF` file.
    pub src_vdz_path: &'a Path,
    /// Source target index (0-based).
    pub src_target_index: usize,
    /// Optional source screen group (`"base"`, `"popup"`, `"master"`).
    pub src_group: Option<&'a str>,
    /// Source panel name, path, or ID.
    pub src_panel: &'a str,
    /// Optional destination panel/popup name (defaults to source panel/window name).
    pub dst_name: Option<&'a str>,
    /// Optional destination folder (base panels only).
    pub dst_folder: Option<&'a str>,
    /// Optional `(old, new)` replacements applied to imported texts, expressions, and alarm groups.
    pub replacements: &'a [(String, String)],
    /// When `true`, validates on a scratch copy without mutating destination `.SwxCF`.
    pub dry_run: bool,
}

/// Result of [`import_panel_from_vdz`].
#[derive(Debug, Clone)]
pub struct CrossVdzPanelImportResult {
    pub created: CreatedScreen,
    pub insert: OfflinePanelInsertResult,
}

/// Opens a `.vdz` archive or a standalone `.SwxCF` compound file into memory.
fn open_project_file(path: &Path) -> Result<Cfb, String> {
    let is_swx = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("swxcf"));
    if is_swx {
        crate::swx::open_swx(path).map_err(|e| e.to_string())
    } else {
        crate::swx::open_vdz(path).map_err(|e| e.to_string())
    }
}

/// Clones an open in-memory CFB so multi-step operations can run transactionally or in `dry_run`.
fn clone_cfb(cfb: &mut Cfb) -> Result<Cfb, String> {
    cfb.flush().map_err(|e| format!("failed to flush .SwxCF: {e}"))?;
    let placeholder = cfb::CompoundFile::create(Cursor::new(Vec::new()))
        .map_err(|e| format!("failed to create scratch CFB: {e}"))?;
    let owned = std::mem::replace(cfb, placeholder);
    let bytes = owned.into_inner().into_inner();
    let cloned = cfb::CompoundFile::open(Cursor::new(bytes.clone()))
        .map_err(|e| format!("failed to open cloned .SwxCF: {e}"))?;
    *cfb = cfb::CompoundFile::open(Cursor::new(bytes))
        .map_err(|e| format!("failed to reopen .SwxCF: {e}"))?;
    Ok(cloned)
}

/// Derives a valid Vijeo object identifier from a local image file stem.
fn default_image_object_name(image_path: &Path) -> String {
    let stem = image_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Image");
    let mut out: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    if out.is_empty() || !out.as_bytes()[0].is_ascii_alphabetic() {
        out = format!("Img_{out}");
    }
    if out.len() > 32 {
        out.truncate(32);
    }
    out
}

/// Inserts a local PNG, JPEG, or BMP image file as a Vijeo 6.3 `Image` (`GUID_IMAGE`) widget
/// directly into a panel (base, popup, or master) of an open `.SwxCF`.
#[allow(clippy::too_many_arguments)]
pub fn insert_image_offline(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    panel: &str,
    image_path: &Path,
    name: Option<&str>,
    x: i32,
    y: i32,
    width: Option<i32>,
    height: Option<i32>,
    dry_run: bool,
) -> Result<OfflinePanelInsertResult, String> {
    let all_screens = screens::list_screens(cfb, target_index, false);
    let mut screen = screens::find_screen(&all_screens, group, panel)?.clone();
    let go_path = format!("{}/GraphicalObject", screen.dir);
    let sf_path = format!("{}/StatusFlags", screen.dir);

    let mut po = match crate::swx::stream(cfb, &go_path) {
        Some(raw) if !raw.is_empty() => PanelObjects::parse(&raw)?,
        _ => PanelObjects { version: 2, objects: Vec::new(), footer: vec![0, 0, 0, 0, 0] },
    };
    let mut sf = match crate::swx::stream(cfb, &sf_path) {
        Some(raw) => StatusFlags::parse(&raw)?,
        None => StatusFlags::empty(),
    };
    let lang = crate::langdb::load(cfb, target_index).and_then(|(_, r)| r.ok());

    let mut taken: Vec<String> = panel_walk(&po)
        .into_iter()
        .map(|(_, p)| p.rsplit('/').next().unwrap_or(&p).to_owned())
        .collect();

    let obj_name = match name.map(str::trim) {
        Some(n) if !n.is_empty() => {
            if taken.iter().any(|t| t.eq_ignore_ascii_case(n)) {
                return Err(format!("an object named '{n}' already exists in panel '{}'", screen.path()));
            }
            taken.push(n.to_owned());
            n.to_owned()
        }
        _ => {
            let base = default_image_object_name(image_path);
            if taken.iter().any(|t| t.eq_ignore_ascii_case(&base)) {
                free_name(&base, &mut taken)
            } else {
                taken.push(base.clone());
                base
            }
        }
    };

    let mut node = build_image_node_from_file(&obj_name, image_path, x, y, width, height)?;
    let rect = node.rect();
    let (w, h) = (rect[2] - rect[0] + 1, rect[3] - rect[1] + 1);
    let mut ids = ObjectIds::read(cfb, &screen.dir, &po)?;
    ids.assign(&mut node)?;
    po.objects.push(([0u8; 16], node));

    // Strict binary round-trip verification before touching the CFB.
    let new_go = po.stream();
    PanelObjects::parse(&new_go)
        .map_err(|e| format!("internal verification failed after inserting Image into GraphicalObject: {e}"))?;
    let var_ids = collect_panel_var_ids(&po);
    sf.update_var_deps(&var_ids);
    let new_sf = sf.encode();
    StatusFlags::parse(&new_sf)
        .map_err(|e| format!("internal verification failed after updating StatusFlags: {e}"))?;

    let objects = screens::parse_panel_objects(&new_go, lang.as_ref())?;
    screen.objects = objects.len();

    if !dry_run {
        ids.commit(cfb)?;
        crate::swx::write_stream(cfb, &go_path, &new_go).map_err(|e| e.to_string())?;
        crate::swx::write_stream(cfb, &sf_path, &new_sf).map_err(|e| e.to_string())?;
    }

    let file_label = image_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("image");
    Ok(OfflinePanelInsertResult {
        screen,
        applied: !dry_run,
        changes: vec![format!("new Image '{obj_name}' from '{file_label}' at ({x}, {y}) ({w}x{h})")],
        objects,
        warnings: Vec::new(),
        notes: Vec::new(),
    })
}

// ---------------------------------------------------------------------------------------------------------------
// Cross-VDZ helpers: name deduplication, BitmapManager embedding, and lenient variable OID resolution
// ---------------------------------------------------------------------------------------------------------------

/// Recursively resolves duplicate object names in `node` (and its children) against `taken`.
fn deduplicate_node_names(node: &mut Node, taken: &mut Vec<String>) -> Result<bool, String> {
    let mut renamed = false;
    let cur = node.name();
    if taken.iter().any(|t| t.eq_ignore_ascii_case(&cur)) {
        let next = free_name(&cur, taken);
        node.rename(&next)?;
        renamed = true;
    } else {
        taken.push(cur);
    }
    if let Node::Group { children, .. } = node {
        for (_, c) in children {
            deduplicate_node_names(c, taken)?;
        }
    }
    Ok(renamed)
}

/// Converts any on-disk `BitmapManager`-referenced `Image` nodes (`save_flags = 0`,
/// `ImagePayload::Managed`) into self-contained embedded `Image` nodes (`save_flags = 9`)
/// by loading the raw BMP/EMF stream from `src_cfb`'s `BitmapManager`.
fn materialize_managed_images(
    node: &mut Node,
    src_cfb: &mut Cfb,
    src_comp_dir: &str,
    warnings: &mut Vec<String>,
) -> Result<usize, String> {
    let mut embedded = 0usize;
    if node.kind() == "Image" {
        if let Ok(mut img) = Image::parse(node.class_data()) {
            if let ImagePayload::Managed { bitmap_id, ref bitmap_key } = img.payload {
                let key_path = format!("{src_comp_dir}/BitmapManager/{bitmap_key}");
                let id_path = format!("{src_comp_dir}/BitmapManager/{bitmap_id}");
                let raw_opt = crate::swx::stream(src_cfb, &key_path)
                    .or_else(|| crate::swx::stream(src_cfb, &id_path));
                if let Some(raw) = raw_opt {
                    if raw.starts_with(b"BM") {
                        img.format_flags &= !0x08;
                        img.save_flags = 9;
                        img.payload = ImagePayload::Bmp(raw);
                        node.set_class_data(&img.write())?;
                        embedded += 1;
                    } else if img.is_emf()
                        || (raw.len() >= 44 && raw[0..4] == [1, 0, 0, 0] && &raw[40..44] == b" EMF")
                    {
                        img.format_flags |= 0x08;
                        img.save_flags = 9;
                        img.payload = ImagePayload::Emf { tag: EMF_TAG, data: raw };
                        node.set_class_data(&img.write())?;
                        embedded += 1;
                    } else {
                        warnings.push(format!(
                            "image '{}' BitmapManager resource '{}' (#{}) has unrecognized format and was left managed",
                            node.name(),
                            bitmap_key,
                            bitmap_id
                        ));
                    }
                } else {
                    warnings.push(format!(
                        "image '{}' references BitmapManager resource '{}' (#{}) not found in source .vdz",
                        node.name(),
                        bitmap_key,
                        bitmap_id
                    ));
                }
            }
        }
    }
    if let Node::Group { children, .. } = node {
        for (_, c) in children {
            embedded += materialize_managed_images(c, src_cfb, src_comp_dir, warnings)?;
        }
    }
    Ok(embedded)
}

/// Builds Vijeo's unresolved placeholder link chain (`:2.0` / `:2.0.0`, OID = 0) so a missing
/// destination variable never retains a stale source OID that could alias an unrelated tag.
fn build_unresolved_placeholder(names: &[&str], last_is_member: bool) -> String {
    let n = names.len();
    if last_is_member && n >= 2 {
        let mut parts: Vec<String> = Vec::with_capacity(n);
        for (i, &seg) in names[..n - 1].iter().enumerate() {
            let kind = if i + 1 == n - 1 { "T" } else { "F" };
            parts.push(format!("{{{kind},2:2.0,{seg}}}"));
        }
        parts.push(format!("{{T,3:2.0.0,{}}}", names[n - 1]));
        return parts.join(".");
    }
    names
        .iter()
        .enumerate()
        .map(|(i, &seg)| {
            let kind = if i + 1 == n { "T" } else { "F" };
            format!("{{{kind},2:2.0,{seg}}}")
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// Rewrites `{F,...}.{T,...}` variable link chains in `raw` against `dst_db`.
/// Variables present in `dst_db` receive their real destination OIDs; missing variables are
/// converted to unresolved `:2.0` placeholders and recorded in `missing` (never leaving stale OIDs).
fn rewrite_raw_links_lenient(raw: &str, dst_db: &TagDb, missing: &mut BTreeSet<String>) -> String {
    if raw.is_empty() || (!raw.contains("{F,") && !raw.contains("{T,")) {
        return raw.to_owned();
    }
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len() + 16);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' && i + 5 < bytes.len() && (bytes[i + 1] == b'F' || bytes[i + 1] == b'T') && bytes[i + 2] == b',' {
            let chain_start = i;
            let mut names: Vec<&str> = Vec::new();
            let mut has_placeholder_or_disk = false;
            let mut last_is_member = false;
            let mut pos = i;
            let mut ok = true;
            loop {
                if pos >= bytes.len() || bytes[pos] != b'{' {
                    ok = false;
                    break;
                }
                let Some(rel_end) = raw[pos..].find('}') else {
                    ok = false;
                    break;
                };
                let token = &raw[pos + 1..pos + rel_end];
                if token.contains(":2.0,") || token.contains(":2.0.") || token.contains(":1.") {
                    has_placeholder_or_disk = true;
                }
                last_is_member = token.starts_with("T,3:");
                let Some((_, seg_name)) = token.rsplit_once(',') else {
                    ok = false;
                    break;
                };
                names.push(seg_name);
                pos += rel_end + 1;
                if pos < bytes.len() && bytes[pos] == b'.' && pos + 1 < bytes.len() && bytes[pos + 1] == b'{' {
                    pos += 1;
                } else {
                    break;
                }
            }
            if ok && has_placeholder_or_disk && !names.is_empty() {
                let full_path = names.join(".");
                match resolve_var_link(dst_db, &full_path) {
                    Ok((_, _, resolved)) => out.push_str(&resolved),
                    Err(_) => {
                        missing.insert(full_path);
                        out.push_str(&build_unresolved_placeholder(&names, last_is_member));
                    }
                }
                i = pos;
                continue;
            }
            out.push('{');
            i = chain_start + 1;
            continue;
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn resolve_expr_lenient(e: &mut Expr, dst_db: &TagDb, missing: &mut BTreeSet<String>) {
    if !e.raw.is_empty() {
        e.raw = rewrite_raw_links_lenient(&e.raw, dst_db, missing);
    }
}

fn resolve_anim_expr_lenient(e: &mut anim::Expr, dst_db: &TagDb, missing: &mut BTreeSet<String>) {
    if !e.raw.is_empty() {
        e.raw = rewrite_raw_links_lenient(&e.raw, dst_db, missing);
    }
}

fn resolve_script_source_lenient(source: &str, dst_db: &TagDb, missing: &mut BTreeSet<String>) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len() + 32);
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' || b == b'\'' {
            let q = b;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == q {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < bytes.len() {
                i += 2;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        if b == b'{' && i + 5 < bytes.len() && (bytes[i + 1] == b'F' || bytes[i + 1] == b'T') && bytes[i + 2] == b',' {
            if let Some(end) = source[i..].find('}') {
                let mut j = i + end + 1;
                while j + 2 < bytes.len() && bytes[j] == b'.' && bytes[j + 1] == b'{' {
                    if let Some(e2) = source[j + 1..].find('}') {
                        j = j + 1 + e2 + 1;
                    } else {
                        break;
                    }
                }
                let chunk = &source[i..j];
                out.push_str(&rewrite_raw_links_lenient(chunk, dst_db, missing));
                i = j;
                continue;
            }
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.') {
                i += 1;
            }
            let ident = &source[start..i];
            let mut cut = ident.len();
            let mut replaced = false;
            loop {
                let cand = &ident[..cut];
                if let Ok((_, _, link)) = resolve_var_link(dst_db, cand) {
                    out.push_str(&link);
                    out.push_str(&ident[cut..]);
                    replaced = true;
                    break;
                }
                match cand.rfind('.') {
                    Some(dot) => cut = dot,
                    None => break,
                }
            }
            if !replaced {
                out.push_str(ident);
            }
            continue;
        }
        let ch = source[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn resolve_actions_lenient(list: &mut [Action], dst_db: &TagDb, missing: &mut BTreeSet<String>) {
    for a in list {
        match &mut a.op {
            Op::BitSet(e)
            | Op::BitReset(e)
            | Op::BitToggle(e)
            | Op::BitMomentaryOn(e)
            | Op::BitMomentaryOff(e) => resolve_expr_lenient(e, dst_db, missing),
            Op::WordSet { dest, value }
            | Op::WordAdd { dest, value }
            | Op::WordSubtract { dest, value } => {
                resolve_expr_lenient(dest, dst_db, missing);
                resolve_expr_lenient(value, dst_db, missing);
            }
            Op::PopupOpen { x, y, .. } => {
                resolve_expr_lenient(x, dst_db, missing);
                resolve_expr_lenient(y, dst_db, missing);
            }
            Op::Script { source, .. } => {
                *source = resolve_script_source_lenient(source, dst_db, missing);
            }
            Op::Decision { cond, if_true, if_false } => {
                resolve_expr_lenient(cond, dst_db, missing);
                resolve_actions_lenient(if_true, dst_db, missing);
                resolve_actions_lenient(if_false, dst_db, missing);
            }
            Op::Other { exprs, .. } => {
                for e in exprs {
                    resolve_expr_lenient(e, dst_db, missing);
                }
            }
            Op::ChangePanel(_) | Op::PreviousPanel | Op::PopupOpenCentered(_) | Op::PopupClose(_) => {}
        }
    }
}

fn resolve_animation_lenient(a: &mut Animation, dst_db: &TagDb, missing: &mut BTreeSet<String>) {
    match a {
        Animation::Visibility(v) => {
            resolve_anim_expr_lenient(&mut v.blink_expr, dst_db, missing);
            resolve_anim_expr_lenient(&mut v.visible_expr, dst_db, missing);
        }
        Animation::Color(c) => {
            for t in [&mut c.fore, &mut c.back, &mut c.line] {
                resolve_anim_expr_lenient(&mut t.control, dst_db, missing);
                for r in &mut t.rows {
                    resolve_anim_expr_lenient(&mut r.value, dst_db, missing);
                }
            }
            resolve_anim_expr_lenient(&mut c.ctrl_tag, dst_db, missing);
        }
        Animation::Fill(f) => {
            for ax in [&mut f.vertical, &mut f.horizontal] {
                resolve_anim_expr_lenient(&mut ax.control, dst_db, missing);
                resolve_anim_expr_lenient(&mut ax.fill_min, dst_db, missing);
                resolve_anim_expr_lenient(&mut ax.fill_max, dst_db, missing);
                resolve_anim_expr_lenient(&mut ax.value_from, dst_db, missing);
                resolve_anim_expr_lenient(&mut ax.value_to, dst_db, missing);
            }
        }
        Animation::Position(p) => {
            for ax in [&mut p.vertical, &mut p.horizontal] {
                resolve_anim_expr_lenient(&mut ax.control, dst_db, missing);
                resolve_anim_expr_lenient(&mut ax.value_from, dst_db, missing);
                resolve_anim_expr_lenient(&mut ax.value_to, dst_db, missing);
                resolve_anim_expr_lenient(&mut ax.pos_start, dst_db, missing);
                resolve_anim_expr_lenient(&mut ax.pos_end, dst_db, missing);
            }
        }
        Animation::Size(s) => {
            for ax in [&mut s.vertical, &mut s.horizontal] {
                resolve_anim_expr_lenient(&mut ax.control, dst_db, missing);
                resolve_anim_expr_lenient(&mut ax.value_from, dst_db, missing);
                resolve_anim_expr_lenient(&mut ax.value_to, dst_db, missing);
                resolve_anim_expr_lenient(&mut ax.size_min, dst_db, missing);
                resolve_anim_expr_lenient(&mut ax.size_max, dst_db, missing);
            }
        }
        Animation::Rotate(r) => {
            resolve_anim_expr_lenient(&mut r.control, dst_db, missing);
            resolve_anim_expr_lenient(&mut r.angle_start, dst_db, missing);
            resolve_anim_expr_lenient(&mut r.angle_end, dst_db, missing);
            resolve_anim_expr_lenient(&mut r.value_from, dst_db, missing);
            resolve_anim_expr_lenient(&mut r.value_to, dst_db, missing);
        }
        Animation::Value(v) => {
            resolve_anim_expr_lenient(&mut v.value_expr, dst_db, missing);
            resolve_anim_expr_lenient(&mut v.input_status_tag, dst_db, missing);
            resolve_anim_expr_lenient(&mut v.expr4, dst_db, missing);
            resolve_anim_expr_lenient(&mut v.interlock_tag, dst_db, missing);
        }
        Animation::Raw { guid, data } if anim::Kind::Touch.guid().as_ref() == Some(guid) => {
            if let Ok(mut touch) = TouchAnimation::parse(data) {
                let before = touch.clone();
                let _ = touch.for_each_expr_mut(|e| {
                    resolve_anim_expr_lenient(e, dst_db, missing);
                    Ok(())
                });
                touch.for_each_script_mut(|s| *s = resolve_script_source_lenient(s, dst_db, missing));
                if touch != before {
                    *data = touch.write();
                }
            }
        }
        Animation::SmartObject(_) | Animation::Raw { .. } => {}
    }
}

/// Leniently resolves all variable links in `node` (animations + class data + SmartObject props +
/// children) against `dst_db`, converting missing variables to `:2.0` placeholders and collecting
/// their names in `missing`.
fn resolve_node_links_lenient(
    node: &mut Node,
    dst_db: &TagDb,
    missing: &mut BTreeSet<String>,
) -> Result<(), String> {
    if let Some(ext) = node.extension() {
        if let Ok(mut anims) = anim::parse_ext(ext) {
            let before = anims.clone();
            for a in &mut anims {
                resolve_animation_lenient(a, dst_db, missing);
            }
            if anims != before {
                node.set_extension(&anim::write_ext(&anims)?)?;
            }
        }
    }
    match node.kind().as_str() {
        "Switch" => {
            if let Ok(mut sw) = Switch::parse(node.class_data()) {
                for e in [&mut sw.lamp, &mut sw.monitor, &mut sw.interlock, &mut sw.visibility]
                    .into_iter()
                    .flatten()
                {
                    resolve_expr_lenient(e, dst_db, missing);
                }
                if let Some((e, _)) = &mut sw.blink {
                    resolve_expr_lenient(e, dst_db, missing);
                }
                if let Some(r) = &mut sw.radio {
                    resolve_expr_lenient(&mut r.tag, dst_db, missing);
                }
                resolve_actions_lenient(&mut sw.on_touch, dst_db, missing);
                resolve_actions_lenient(&mut sw.on_release, dst_db, missing);
                resolve_actions_lenient(&mut sw.while_pressed, dst_db, missing);
                node.set_class_data(&sw.to_bytes())?;
            }
        }
        "Lamp" => {
            if let Ok(mut lm) = Lamp::parse(node.class_data()) {
                match &mut lm.source {
                    LampSource::Bits(v) => {
                        for e in v {
                            resolve_expr_lenient(e, dst_db, missing);
                        }
                    }
                    LampSource::Word { expr, .. } => resolve_expr_lenient(expr, dst_db, missing),
                }
                if let Some(e) = &mut lm.visibility {
                    resolve_expr_lenient(e, dst_db, missing);
                }
                if let Some((e, _)) = &mut lm.blink {
                    resolve_expr_lenient(e, dst_db, missing);
                }
                node.set_class_data(&lm.to_bytes())?;
            }
        }
        "DataDisplay" => {
            if let Ok(mut dd) = DataDisplay::parse(node.class_data()) {
                if let Some(e) = &mut dd.variable {
                    resolve_expr_lenient(e, dst_db, missing);
                }
                if let Some(inp) = &mut dd.input {
                    if let Some((_, Some((max, min)))) = &mut inp.range {
                        resolve_expr_lenient(max, dst_db, missing);
                        resolve_expr_lenient(min, dst_db, missing);
                    }
                    if let Some(e) = &mut inp.barcode.expr {
                        resolve_expr_lenient(e, dst_db, missing);
                    }
                    if let Some(e) = &mut inp.error_status.expr {
                        resolve_expr_lenient(e, dst_db, missing);
                    }
                    if let Some(e) = &mut inp.trigger.expr {
                        resolve_expr_lenient(e, dst_db, missing);
                    }
                    if let Some((e, _)) = &mut inp.status.expr {
                        resolve_expr_lenient(e, dst_db, missing);
                    }
                }
                for opt in [
                    &mut dd.hihi,
                    &mut dd.hi,
                    &mut dd.lo,
                    &mut dd.lolo,
                    &mut dd.visibility,
                    &mut dd.interlock,
                ] {
                    if let Some(e) = &mut opt.expr {
                        resolve_expr_lenient(e, dst_db, missing);
                    }
                }
                if let Some((e, _)) = &mut dd.blink.expr {
                    resolve_expr_lenient(e, dst_db, missing);
                }
                node.set_class_data(&dd.to_bytes())?;
            }
        }
        "NativeList" => {
            if let Ok(mut nl) = NativeList::parse(node.class_data()) {
                for e in nl.expressions_mut() {
                    resolve_expr_lenient(e, dst_db, missing);
                }
                node.set_class_data(&nl.write())?;
            }
        }
        "BarGraph" => {
            if let Ok(mut bg) = BarGraph::parse(node.class_data()) {
                resolve_expr_lenient(&mut bg.variable, dst_db, missing);
                resolve_expr_lenient(&mut bg.min_expr, dst_db, missing);
                resolve_expr_lenient(&mut bg.max_expr, dst_db, missing);
                resolve_expr_lenient(&mut bg.scale_expr, dst_db, missing);
                node.set_class_data(&bg.write())?;
            }
        }
        "Meter" => {
            if let Ok(mut m) = Meter::parse(node.class_data()) {
                resolve_expr_lenient(&mut m.variable, dst_db, missing);
                resolve_expr_lenient(&mut m.min_expr, dst_db, missing);
                resolve_expr_lenient(&mut m.max_expr, dst_db, missing);
                resolve_expr_lenient(&mut m.scale_expr, dst_db, missing);
                node.set_class_data(&m.write())?;
            }
        }
        "TrendGraph" => {
            if let Ok(mut tg) = TrendGraph::parse(node.class_data()) {
                resolve_expr_lenient(&mut tg.trigger_clear, dst_db, missing);
                for ch in &mut tg.channels {
                    resolve_expr_lenient(&mut ch.variable, dst_db, missing);
                }
                node.set_class_data(&tg.write())?;
            }
        }
        _ => {}
    }
    let is_so = smartobj::item_id(node).is_some() || node.kind() == "SmartObject";
    let group_ver = node
        .class_data()
        .get(..4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    if let Node::Group { children, tail, .. } = node {
        if is_so {
            if let Some(v) = group_ver {
                if let Ok(mut t) = smartobj::Tail::parse(v, tail) {
                    let mut changed = false;
                    for p in &mut t.props {
                        if let PropValue::Tag { expr, .. } = &mut p.value {
                            let old_raw = expr.raw.clone();
                            resolve_expr_lenient(expr, dst_db, missing);
                            if expr.raw != old_raw {
                                changed = true;
                            }
                        }
                    }
                    if changed {
                        *tail = t.write();
                    }
                }
            }
        }
        for (_, c) in children {
            resolve_node_links_lenient(c, dst_db, missing)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// Public cross-VDZ entry points: `copy_objects_from_vdz` and `import_panel_from_vdz`
// ---------------------------------------------------------------------------------------------------------------

/// Copies selected objects (or ALL top-level objects when `opts.object_paths` is empty) from a
/// panel in another `.vdz` / `.SwxCF` directly into a destination panel of `dst_cfb`.
pub fn copy_objects_from_vdz(
    dst_cfb: &mut Cfb,
    dst_target_index: usize,
    dst_group: Option<&str>,
    dst_panel: &str,
    opts: &CrossVdzCopyOptions<'_>,
) -> Result<OfflinePanelInsertResult, String> {
    for (i, (old, _)) in opts.replacements.iter().enumerate() {
        if old.is_empty() {
            return Err(format!("replacements[{i}]: pattern to replace cannot be empty"));
        }
    }

    let mut src_cfb = open_project_file(opts.src_vdz_path)?;
    let src_screens = screens::list_screens(&mut src_cfb, opts.src_target_index, false);
    let src_screen = screens::find_screen(&src_screens, opts.src_group, opts.src_panel)?.clone();
    let src_comp_dir = comp_dir_of(&src_screen.dir);
    let src_go_path = format!("{}/GraphicalObject", src_screen.dir);

    let src_po = match crate::swx::stream(&mut src_cfb, &src_go_path) {
        Some(raw) if !raw.is_empty() => PanelObjects::parse(&raw)?,
        _ => PanelObjects { version: 2, objects: Vec::new(), footer: vec![0, 0, 0, 0, 0] },
    };
    let src_lang = crate::langdb::load(&mut src_cfb, opts.src_target_index)
        .map(|(_, res)| res)
        .transpose()?;

    // Resolve the nodes to copy from source panel.
    let selected: Vec<(String, Node)> = if opts.object_paths.is_empty() {
        src_po
            .objects
            .iter()
            .map(|(_, n)| (n.name(), n.clone()))
            .collect()
    } else {
        let mut out = Vec::with_capacity(opts.object_paths.len());
        for q in opts.object_paths {
            let at = panel_resolve(&src_po, q)
                .map_err(|e| format!("source panel '{}': {e}", src_screen.path()))?;
            let node = panel_node(&src_po, &at).clone();
            out.push((q.clone(), node));
        }
        out
    };

    // Load destination panel, LangTable, TagDb, and StatusFlags.
    let dst_screens = screens::list_screens(dst_cfb, dst_target_index, false);
    let mut dst_screen = screens::find_screen(&dst_screens, dst_group, dst_panel)?.clone();
    let dst_comp_dir = comp_dir_of(&dst_screen.dir);
    let src_parts = super::native_parts::NativeParts::load(&mut src_cfb, &src_comp_dir)?;
    let mut dst_parts = super::native_parts::NativeParts::load(dst_cfb, &dst_comp_dir)?;
    let dst_go_path = format!("{}/GraphicalObject", dst_screen.dir);
    let dst_sf_path = format!("{}/StatusFlags", dst_screen.dir);

    let mut dst_po = match crate::swx::stream(dst_cfb, &dst_go_path) {
        Some(raw) if !raw.is_empty() => PanelObjects::parse(&raw)?,
        _ => PanelObjects { version: 2, objects: Vec::new(), footer: vec![0, 0, 0, 0, 0] },
    };
    let (dst_lang_path, dst_lang_res) = crate::langdb::load(dst_cfb, dst_target_index)
        .ok_or("destination target is missing LangManager/LangManagerData")?;
    let mut dst_lang = dst_lang_res?;
    let dst_db = load_tagdb(dst_cfb, dst_target_index)?;
    let dst_alarm_groups = smartobj::alarm_group_name_ids_with_cfb(dst_cfb, &dst_comp_dir, &dst_db);
    let mut dst_sf = match crate::swx::stream(dst_cfb, &dst_sf_path) {
        Some(raw) => StatusFlags::parse(&raw)?,
        None => StatusFlags::empty(),
    };

    let mut taken: Vec<String> = panel_walk(&dst_po)
        .into_iter()
        .map(|(_, p)| p.rsplit('/').next().unwrap_or(&p).to_owned())
        .collect();
    let mut ids = ObjectIds::read(dst_cfb, &dst_screen.dir, &dst_po)?;
    let mut changes = Vec::new();
    let mut warnings = Vec::new();
    let mut notes = Vec::new();
    let mut missing_vars = BTreeSet::new();
    let mut lang_dirty = false;
    let mut total_strings_copied = 0usize;
    let mut total_images_embedded = 0usize;

    dst_lang.begin_batch()?;
    let copy_res: Result<(), String> = (|| {
        for (src_label, mut node) in selected {
            let orig_name = node.name();
            dst_parts.copy_node(Some(&src_parts), &mut node)?;
            let was_renamed = deduplicate_node_names(&mut node, &mut taken)?;

            if let Some((dx, dy)) = opts.offset {
                if dx != 0 || dy != 0 {
                    node.shift(dx, dy)?;
                }
            }

            total_images_embedded +=
                materialize_managed_images(&mut node, &mut src_cfb, &src_comp_dir, &mut warnings)?;

            if let Some(ref sl) = src_lang {
                let mut remapped = HashMap::new();
                let copied = copy_node_lang_strings_from(&mut node, sl, &mut dst_lang, &mut remapped)?;
                if copied > 0 {
                    lang_dirty = true;
                    total_strings_copied += copied;
                }
            }

            for (old, new) in opts.replacements {
                let mut ids = Vec::new();
                collect_all_string_ids(&node, &mut ids);
                for id in ids {
                    for li in 0..dst_lang.languages as usize {
                        if let Some(cur) = dst_lang.text_for_language(li, id).map(str::to_owned) {
                            if cur.contains(old.as_str()) {
                                dst_lang.set_for_language(li, id, &cur.replace(old.as_str(), new.as_str()))?;
                                lang_dirty = true;
                            }
                        }
                    }
                }
                let _ = smartobj::replace_alarm_groups(&mut node, &dst_alarm_groups, old, new)?;
                let _ = replace_node_structured_and_raw(&mut node, &dst_alarm_groups, old, new)?;
            }

            super::disk::bind_alarm_summaries(&mut node, &dst_alarm_groups)?;
            resolve_node_links_lenient(&mut node, &dst_db, &mut missing_vars)?;
            ids.assign(&mut node)?;

            let final_name = node.name();
            if was_renamed {
                changes.push(format!(
                    "copied {} '{src_label}' from {} as '{final_name}' (renamed from '{orig_name}')",
                    node.kind(),
                    src_screen.path()
                ));
            } else {
                changes.push(format!(
                    "copied {} '{final_name}' from {}",
                    node.kind(),
                    src_screen.path()
                ));
            }
            dst_po.objects.push(([0u8; 16], node));
        }
        Ok(())
    })();

    if let Err(e) = copy_res {
        dst_lang.abort_batch();
        return Err(e);
    }
    dst_lang.commit_batch()?;

    for var in missing_vars {
        warnings.push(format!(
            "variable '{var}' not found in destination TagDatabase (left as unresolved placeholder)"
        ));
    }
    if total_strings_copied > 0 {
        notes.push(format!(
            "remapped {total_strings_copied} LangManagerData string reference(s) with fonts"
        ));
    }
    if total_images_embedded > 0 {
        notes.push(format!(
            "embedded {total_images_embedded} BitmapManager image(s) from source .vdz"
        ));
    }

    // Strict binary round-trip verification before mutating destination CFB.
    let new_go = dst_po.stream();
    PanelObjects::parse(&new_go)
        .map_err(|e| format!("internal verification failed after cross-VDZ copy into GraphicalObject: {e}"))?;
    let var_ids = collect_panel_var_ids(&dst_po);
    dst_sf.update_var_deps(&var_ids);
    let new_sf = dst_sf.encode();
    StatusFlags::parse(&new_sf)
        .map_err(|e| format!("internal verification failed after updating StatusFlags: {e}"))?;

    let objects = screens::parse_panel_objects_with_alarm_groups(&new_go, Some(&dst_lang), &dst_alarm_groups)?;
    dst_screen.objects = objects.len();

    if !opts.dry_run {
        dst_parts.commit(dst_cfb, &dst_comp_dir)?;
        ids.commit(dst_cfb)?;
        crate::swx::write_stream(dst_cfb, &dst_go_path, &new_go).map_err(|e| e.to_string())?;
        crate::swx::write_stream(dst_cfb, &dst_sf_path, &new_sf).map_err(|e| e.to_string())?;
        if lang_dirty {
            crate::swx::write_stream(dst_cfb, &dst_lang_path, &dst_lang.b).map_err(|e| e.to_string())?;
        }
    }

    Ok(OfflinePanelInsertResult {
        screen: dst_screen,
        applied: !opts.dry_run,
        changes,
        objects,
        warnings,
        notes,
    })
}

/// Imports an entire panel (base panel or popup window) from another `.vdz` / `.SwxCF` into
/// `dst_cfb` by creating the destination panel via [`screens::create_panel`] or
/// [`screens::create_popup_window`] and populating its `GraphicalObject`, `LangManagerData`, and
/// `StatusFlags` via [`copy_objects_from_vdz`].
pub fn import_panel_from_vdz(
    dst_cfb: &mut Cfb,
    dst_target_index: usize,
    opts: &CrossVdzPanelImportOptions<'_>,
) -> Result<CrossVdzPanelImportResult, String> {
    let mut src_cfb = open_project_file(opts.src_vdz_path)?;
    let src_screens = screens::list_screens(&mut src_cfb, opts.src_target_index, false);
    let src_screen = screens::find_screen(&src_screens, opts.src_group, opts.src_panel)?.clone();

    let is_popup = src_screen.group == screens::POPUP;
    let src_popup_info = if is_popup {
        let win_name = src_screen.window.as_ref().map(|(w, _)| w.as_str());
        screens::list_popup_windows(&mut src_cfb, opts.src_target_index)
            .ok()
            .and_then(|wins| {
                wins.into_iter().find(|w| {
                    win_name.is_some_and(|wn| w.name.eq_ignore_ascii_case(wn))
                        || src_screen.dir.starts_with(&format!("{}/", w.dir))
                })
            })
    } else {
        None
    };

    if is_popup && opts.dst_folder.is_some() {
        return Err("popup windows cannot be placed inside a folder (`dst_folder` only applies to base panels)".into());
    }

    let default_name = if is_popup {
        src_screen
            .window
            .as_ref()
            .map(|(w, _)| w.as_str())
            .filter(|w| !w.is_empty())
            .unwrap_or(&src_screen.name)
    } else {
        src_screen.name.as_str()
    };
    let dst_name = opts
        .dst_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_name);

    // Execute transactionally on a cloned CFB so errors or `dry_run` never partially mutate `dst_cfb`.
    let mut scratch = clone_cfb(dst_cfb)?;
    let created = if is_popup {
        let created = screens::create_popup_window(&mut scratch, dst_target_index, dst_name)?;
        if let Some(info) = &src_popup_info {
            let changes = PopupWindowEditChanges {
                width: (info.width >= 32).then_some(info.width),
                height: (info.height >= 32).then_some(info.height),
                top: Some(info.top),
                left: Some(info.left),
                mode: Some(info.mode),
                always_on_top: Some(info.always_on_top),
                window_style: Some(info.window_style),
                lock_out_base_panel: Some(info.lock_out_base_panel),
                description: (!info.description.is_empty()).then(|| info.description.clone()),
            };
            let _ = screens::edit_popup_window(&mut scratch, dst_target_index, &created.name, &changes, false);
        }
        created
    } else {
        screens::create_panel(&mut scratch, dst_target_index, dst_name, opts.dst_folder)?
    };

    let dst_group = if is_popup { screens::POPUP } else { screens::BASE };
    let copy_opts = CrossVdzCopyOptions {
        src_vdz_path: opts.src_vdz_path,
        src_target_index: opts.src_target_index,
        src_group: Some(src_screen.group),
        src_panel: &src_screen.path(),
        object_paths: &[],
        replacements: opts.replacements,
        offset: None,
        dry_run: false,
    };
    let mut insert = copy_objects_from_vdz(&mut scratch, dst_target_index, Some(dst_group), &created.path, &copy_opts)?;

    if opts.dry_run {
        insert.applied = false;
    } else {
        *dst_cfb = scratch;
    }

    Ok(CrossVdzPanelImportResult { created, insert })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{render_panel_svg, RenderOptions};

    const PACKAGING_VDZ: &str = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Packaging_TempCtrl_HW_M221.vdz";
    const MODBUS_VDZ: &str = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz";
    const HARDWIRED_VDZ: &str = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz";
    const ALARMAS_VDZ: &str = concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus\McpAlarmas.vdz");

    #[test]
    fn placeholder_and_default_image_name_helpers() {
        assert_eq!(build_unresolved_placeholder(&["MotorRun"], false), "{T,2:2.0,MotorRun}");
        assert_eq!(
            build_unresolved_placeholder(&["Planta", "Linea1", "Temp"], false),
            "{F,2:2.0,Planta}.{F,2:2.0,Linea1}.{T,2:2.0,Temp}"
        );
        assert_eq!(
            build_unresolved_placeholder(&["Planta", "Bomba1", "Run"], true),
            "{F,2:2.0,Planta}.{T,2:2.0,Bomba1}.{T,3:2.0.0,Run}"
        );
        assert_eq!(default_image_object_name(Path::new("logo_main.png")), "logo_main");
        assert_eq!(default_image_object_name(Path::new("123-pump icon.jpg")), "Img_123_pump_icon");
    }

    #[test]
    fn insert_image_offline_png_jpeg_bmp_roundtrip_and_render() {
        let p = Path::new(ALARMAS_VDZ);
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let all = screens::list_screens(&mut cfb, 0, false);
        let first_base = all.iter().find(|s| s.group == screens::BASE).unwrap().clone();
        let go_path = format!("{}/GraphicalObject", first_base.dir);
        let go_before = crate::swx::stream(&mut cfb, &go_path);

        let tmp = std::env::temp_dir().join(format!("vijeo_cross_img_test_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();

        // Build real PNG (100x30) + BMP + 4x4 JPEG on disk.
        let mut pm = resvg::tiny_skia::Pixmap::new(100, 30).unwrap();
        pm.fill(resvg::tiny_skia::Color::from_rgba8(20, 140, 60, 255));
        let png_path = tmp.join("plant_logo.png");
        std::fs::write(&png_path, pm.encode_png().unwrap()).unwrap();

        let (_, _, bmp_bytes) =
            crate::widgets::image::decode_image_bytes_to_bmp(&std::fs::read(&png_path).unwrap(), "plant_logo.png")
                .unwrap();
        let bmp_path = tmp.join("banner.bmp");
        std::fs::write(&bmp_path, &bmp_bytes).unwrap();

        // Genuine 4x4 baseline JPEG (red RGB ~(220, 40, 20)).
        const SAMPLE_4X4_JPEG: &[u8] = &[
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x01, 0x00, 0x60,
            0x00, 0x60, 0x00, 0x00, 0xFF, 0xDB, 0x00, 0x43, 0x00, 0x08, 0x06, 0x06, 0x07, 0x06, 0x05, 0x08,
            0x07, 0x07, 0x07, 0x09, 0x09, 0x08, 0x0A, 0x0C, 0x14, 0x0D, 0x0C, 0x0B, 0x0B, 0x0C, 0x19, 0x12,
            0x13, 0x0F, 0x14, 0x1D, 0x1A, 0x1F, 0x1E, 0x1D, 0x1A, 0x1C, 0x1C, 0x20, 0x24, 0x2E, 0x27, 0x20,
            0x22, 0x2C, 0x23, 0x1C, 0x1C, 0x28, 0x37, 0x29, 0x2C, 0x30, 0x31, 0x34, 0x34, 0x34, 0x1F, 0x27,
            0x39, 0x3D, 0x38, 0x32, 0x3C, 0x2E, 0x33, 0x34, 0x32, 0xFF, 0xDB, 0x00, 0x43, 0x01, 0x09, 0x09,
            0x09, 0x0C, 0x0B, 0x0C, 0x18, 0x0D, 0x0D, 0x18, 0x32, 0x21, 0x1C, 0x21, 0x32, 0x32, 0x32, 0x32,
            0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
            0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
            0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0xFF, 0xC0,
            0x00, 0x11, 0x08, 0x00, 0x04, 0x00, 0x04, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11,
            0x01, 0xFF, 0xC4, 0x00, 0x1F, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09,
            0x0A, 0x0B, 0xFF, 0xC4, 0x00, 0xB5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05,
            0x05, 0x04, 0x04, 0x00, 0x00, 0x01, 0x7D, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21,
            0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xA1, 0x08, 0x23,
            0x42, 0xB1, 0xC1, 0x15, 0x52, 0xD1, 0xF0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0A, 0x16, 0x17,
            0x18, 0x19, 0x1A, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A,
            0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A,
            0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A,
            0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8A, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99,
            0x9A, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8, 0xA9, 0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7,
            0xB8, 0xB9, 0xBA, 0xC2, 0xC3, 0xC4, 0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5,
            0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xE1, 0xE2, 0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF1,
            0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9, 0xFA, 0xFF, 0xC4, 0x00, 0x1F, 0x01, 0x00, 0x03,
            0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
            0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0xFF, 0xC4, 0x00, 0xB5, 0x11, 0x00,
            0x02, 0x01, 0x02, 0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77, 0x00,
            0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13,
            0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xA1, 0xB1, 0xC1, 0x09, 0x23, 0x33, 0x52, 0xF0, 0x15,
            0x62, 0x72, 0xD1, 0x0A, 0x16, 0x24, 0x34, 0xE1, 0x25, 0xF1, 0x17, 0x18, 0x19, 0x1A, 0x26, 0x27,
            0x28, 0x29, 0x2A, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
            0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
            0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88,
            0x89, 0x8A, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6,
            0xA7, 0xA8, 0xA9, 0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xC2, 0xC3, 0xC4,
            0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xE2,
            0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9,
            0xFA, 0xFF, 0xDA, 0x00, 0x0C, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3F, 0x00, 0xE6,
            0xE8, 0xA2, 0x8A, 0xF9, 0xB3, 0xF5, 0x23, 0xFF, 0xD9,
        ];
        let jpg_path = tmp.join("photo.jpg");
        std::fs::write(&jpg_path, SAMPLE_4X4_JPEG).unwrap();

        // 1. Dry-run must not mutate CFB.
        let dry = insert_image_offline(
            &mut cfb,
            0,
            Some("base"),
            &first_base.name,
            &png_path,
            Some("ImgDry"),
            10,
            10,
            None,
            None,
            true,
        )
        .unwrap();
        assert!(!dry.applied);
        assert_eq!(crate::swx::stream(&mut cfb, &go_path), go_before);

        // 2. Insert PNG (explicit name, native 24x12), BMP twice (auto-deduplicated names), JPEG (explicit size).
        let r1 = insert_image_offline(
            &mut cfb,
            0,
            Some("base"),
            &first_base.name,
            &png_path,
            Some("LogoMain"),
            10,
            10,
            None,
            None,
            false,
        )
        .unwrap();
        assert!(r1.applied);
        assert!(r1.objects.iter().any(|o| o.name == "LogoMain" && o.width == 100 && o.height == 30));

        // Duplicate explicit name must fail.
        assert!(insert_image_offline(
            &mut cfb,
            0,
            Some("base"),
            &first_base.name,
            &png_path,
            Some("LogoMain"),
            50,
            10,
            None,
            None,
            false,
        )
        .is_err());

        let r2 = insert_image_offline(
            &mut cfb,
            0,
            Some("base"),
            &first_base.name,
            &bmp_path,
            None,
            120,
            10,
            None,
            None,
            false,
        )
        .unwrap();
        assert!(r2.objects.iter().any(|o| o.name == "banner"));
        let r3 = insert_image_offline(
            &mut cfb,
            0,
            Some("base"),
            &first_base.name,
            &bmp_path,
            None,
            230,
            10,
            None,
            None,
            false,
        )
        .unwrap();
        assert!(r3.objects.iter().any(|o| o.name == "banner01"));

        let r4 = insert_image_offline(
            &mut cfb,
            0,
            Some("base"),
            &first_base.name,
            &jpg_path,
            Some("PhotoJpg"),
            10,
            60,
            Some(80),
            Some(40),
            false,
        )
        .unwrap();
        assert!(r4.objects.iter().any(|o| o.name == "PhotoJpg" && o.width == 80 && o.height == 40));

        // Verify PanelObjects + Image::parse round-trip AND render.rs SVG output.
        let po = PanelObjects::parse(&crate::swx::stream(&mut cfb, &go_path).unwrap()).unwrap();
        let img_nodes: Vec<&Node> = po.objects.iter().map(|(_, n)| n).filter(|n| n.kind() == "Image").collect();
        assert_eq!(img_nodes.len(), 4);
        for n in img_nodes {
            let parsed = Image::parse(n.class_data()).unwrap();
            assert_eq!(parsed.payload.format_name(), "BMP");
            assert!(parsed.payload.byte_len() > 54);
        }

        let rendered = render_panel_svg(&mut cfb, 0, Some("base"), &first_base.name, None, &RenderOptions::default()).unwrap();
        assert!(rendered.svg.contains("<svg") && rendered.svg.contains("</svg>"));
        assert!(rendered.svg.contains("plant_logo.png"), "SVG should show PNG resource name");
        assert!(rendered.svg.contains("banner.bmp"), "SVG should show BMP resource name");
        assert!(rendered.svg.contains("photo.jpg"), "SVG should show JPEG resource name");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn copy_objects_from_vdz_remaps_lang_fonts_embeds_images_and_warns_missing_vars() {
        let src_path = Path::new(PACKAGING_VDZ);
        let dst_path = Path::new(ALARMAS_VDZ);
        if !src_path.is_file() || !dst_path.is_file() {
            return;
        }
        let mut dst_cfb = crate::swx::open_vdz(dst_path).unwrap();
        let dst_screens = screens::list_screens(&mut dst_cfb, 0, false);
        let dst_base = dst_screens.iter().find(|s| s.group == screens::BASE).unwrap().clone();
        let dst_go_path = format!("{}/GraphicalObject", dst_base.dir);
        let (dst_lang_path, dst_lang_before_res) = crate::langdb::load(&mut dst_cfb, 0).unwrap();
        let dst_lang_before = dst_lang_before_res.unwrap();
        let dst_lang_raw_before = crate::swx::stream(&mut dst_cfb, &dst_lang_path).unwrap();
        let dst_go_before = crate::swx::stream(&mut dst_cfb, &dst_go_path);
        let dst_db = load_tagdb(&mut dst_cfb, 0).unwrap();
        let existing_var = dst_db.vars.iter().find(|v| !v.name.starts_with('_')).unwrap().clone();

        // Pick a source panel in Packaging_TempCtrl_HW_M221.vdz that has an Image + Texts + variable-bound widgets.
        let mut src_cfb = crate::swx::open_vdz(src_path).unwrap();
        let src_screens = screens::list_screens(&mut src_cfb, 0, false);
        let flow = src_screens
            .iter()
            .find(|s| s.group == screens::BASE && s.name.eq_ignore_ascii_case("Flow"))
            .unwrap()
            .clone();
        let src_read = screens::read_panel_objects(&mut src_cfb, 0, Some("base"), &flow.name).unwrap();
        let src_var_sample = src_read
            .objects
            .iter()
            .flat_map(|o| o.variables.iter())
            .find(|v| !v.starts_with('_'))
            .cloned();

        // 1. Dry-run leaves destination completely unchanged.
        let dry_opts = CrossVdzCopyOptions {
            src_vdz_path: src_path,
            src_target_index: 0,
            src_group: Some("base"),
            src_panel: &flow.name,
            object_paths: &[],
            replacements: &[],
            offset: Some((5, 5)),
            dry_run: true,
        };
        let dry = copy_objects_from_vdz(&mut dst_cfb, 0, Some("base"), &dst_base.name, &dry_opts).unwrap();
        assert!(!dry.applied);
        assert_eq!(crate::swx::stream(&mut dst_cfb, &dst_go_path), dst_go_before);
        assert_eq!(crate::swx::stream(&mut dst_cfb, &dst_lang_path).unwrap(), dst_lang_raw_before);

        // 2. Copy ALL objects from Packaging::Flow into McpAlarmas::Panel1, replacing one variable with an existing dst var.
        let replacements: Vec<(String, String)> = src_var_sample
            .as_ref()
            .map(|sv| vec![(sv.clone(), existing_var.name.clone())])
            .unwrap_or_default();
        let opts = CrossVdzCopyOptions {
            src_vdz_path: src_path,
            src_target_index: 0,
            src_group: Some("base"),
            src_panel: &flow.name,
            object_paths: &[],
            replacements: &replacements,
            offset: None,
            dry_run: false,
        };
        let res = copy_objects_from_vdz(&mut dst_cfb, 0, Some("base"), &dst_base.name, &opts).unwrap();
        assert!(res.applied);
        assert!(res.objects.len() >= src_read.objects.len());

        // LangManagerData must have newly allocated entries (strings + fonts) from source.
        let (_, dst_lang_after_res) = crate::langdb::load(&mut dst_cfb, 0).unwrap();
        let dst_lang_after = dst_lang_after_res.unwrap();
        assert!(
            dst_lang_after.entries.len() > dst_lang_before.entries.len(),
            "expected copied strings in destination LangTable"
        );

        // Copied Image01 from Packaging::Flow must be embedded BMP and parse cleanly.
        let dst_po = PanelObjects::parse(&crate::swx::stream(&mut dst_cfb, &dst_go_path).unwrap()).unwrap();
        let img = dst_po.objects.iter().find(|(_, n)| n.kind() == "Image").expect("Image01 should be copied");
        let parsed_img = Image::parse(img.1.class_data()).unwrap();
        assert_eq!(parsed_img.payload.format_name(), "BMP");
        assert!(parsed_img.payload.byte_len() > 1000);

        // Replaced variable must resolve to existing_var's real OID in StatusFlags; missing vars must warn and NEVER cause broken OIDs!
        if src_var_sample.is_some() {
            let sf = StatusFlags::parse(&crate::swx::stream(&mut dst_cfb, &format!("{}/StatusFlags", dst_base.dir)).unwrap()).unwrap();
            assert!(
                sf.deps.contains(&format!("(1){}", existing_var.id)),
                "StatusFlags should contain resolved destination var OID (1){}: {:?}",
                existing_var.id,
                sf.deps
            );
        }
        assert!(!res.warnings.is_empty(), "expected missing-variable warnings when copying across unrelated VDZs");
        let target_streams: Vec<_> = crate::swx::all_streams(&mut dst_cfb)
            .into_iter()
            .filter(|(k, _)| k.replace('\\', "/").starts_with("/Targets/Target 1/"))
            .collect();
        let usage = crate::usage::scan(&dst_db, &target_streams);
        assert!(
            usage.broken.is_empty(),
            "cross-VDZ copy must never leave stale source OIDs (broken={:?})",
            usage.broken
        );

        // 3. Copy selected object a second time -> duplicate name auto-resolved!
        let second_opts = CrossVdzCopyOptions {
            src_vdz_path: src_path,
            src_target_index: 0,
            src_group: Some("base"),
            src_panel: &flow.name,
            object_paths: &[img.1.name()],
            replacements: &[],
            offset: Some((10, 10)),
            dry_run: false,
        };
        let res2 = copy_objects_from_vdz(&mut dst_cfb, 0, Some("base"), &dst_base.name, &second_opts).unwrap();
        assert!(res2.applied);
        assert!(res2.changes[0].contains("renamed from"), "expected duplicate rename note: {:?}", res2.changes);
    }

    #[test]
    fn import_panel_from_vdz_base_and_popup_roundtrip() {
        let src_pkg = Path::new(PACKAGING_VDZ);
        let src_mb = Path::new(MODBUS_VDZ);
        let dst_hw = Path::new(HARDWIRED_VDZ);
        if !src_pkg.is_file() || !src_mb.is_file() || !dst_hw.is_file() {
            return;
        }
        let mut dst_cfb = crate::swx::open_vdz(dst_hw).unwrap();
        let before_count = screens::list_screens(&mut dst_cfb, 0, false).len();

        // 1. Dry-run base panel import must not create a screen.
        let dry_base = import_panel_from_vdz(
            &mut dst_cfb,
            0,
            &CrossVdzPanelImportOptions {
                src_vdz_path: src_pkg,
                src_target_index: 0,
                src_group: Some("base"),
                src_panel: "Flow",
                dst_name: Some("ImportedFlow"),
                dst_folder: None,
                replacements: &[],
                dry_run: true,
            },
        )
        .unwrap();
        assert!(!dry_base.insert.applied);
        assert_eq!(screens::list_screens(&mut dst_cfb, 0, false).len(), before_count);

        // 2. Real base panel import from Packaging::Flow into Compact_Hardwired.
        let imp_base = import_panel_from_vdz(
            &mut dst_cfb,
            0,
            &CrossVdzPanelImportOptions {
                src_vdz_path: src_pkg,
                src_target_index: 0,
                src_group: Some("base"),
                src_panel: "Flow",
                dst_name: Some("ImportedFlow"),
                dst_folder: None,
                replacements: &[],
                dry_run: false,
            },
        )
        .unwrap();
        assert!(imp_base.insert.applied);
        assert_eq!(imp_base.created.name, "ImportedFlow");
        assert!(!imp_base.insert.objects.is_empty());

        let rendered = render_panel_svg(&mut dst_cfb, 0, Some("base"), "ImportedFlow", None, &RenderOptions::default()).unwrap();
        assert!(rendered.object_count > 0);
        assert!(rendered.svg.contains("<svg") && rendered.svg.contains("</svg>"));

        // 3. Import a popup window from Compact_Modbus into Compact_Hardwired.
        let mut mb_cfb = crate::swx::open_vdz(src_mb).unwrap();
        let mb_popup = screens::list_screens(&mut mb_cfb, 0, false)
            .into_iter()
            .find(|s| s.group == screens::POPUP)
            .expect("Compact_Modbus should have a popup window");
        let imp_popup = import_panel_from_vdz(
            &mut dst_cfb,
            0,
            &CrossVdzPanelImportOptions {
                src_vdz_path: src_mb,
                src_target_index: 0,
                src_group: Some("popup"),
                src_panel: &mb_popup.path(),
                dst_name: Some("ImportedPopupWin"),
                dst_folder: None,
                replacements: &[],
                dry_run: false,
            },
        )
        .unwrap();
        assert!(imp_popup.insert.applied);
        assert_eq!(imp_popup.created.group, screens::POPUP);
        assert_eq!(imp_popup.created.name, "ImportedPopupWin");

        // Verify zero broken variable OIDs in destination after both imports.
        let dst_db = load_tagdb(&mut dst_cfb, 0).unwrap();
        let target_streams: Vec<_> = crate::swx::all_streams(&mut dst_cfb)
            .into_iter()
            .filter(|(k, _)| k.replace('\\', "/").starts_with("/Targets/Target 1/"))
            .collect();
        let usage = crate::usage::scan(&dst_db, &target_streams);
        assert!(usage.broken.is_empty(), "broken OIDs after panel imports: {:?}", usage.broken);
    }
}
