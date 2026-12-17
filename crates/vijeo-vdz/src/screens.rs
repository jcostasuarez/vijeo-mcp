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
    /// Popup window width in pixels (for `POPUP` screens, read from `PageListProperties`).
    pub window_width: Option<u32>,
    /// Popup window height in pixels (for `POPUP` screens, read from `PageListProperties`).
    pub window_height: Option<u32>,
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

/// Result of [`move_panel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedScreen {
    pub group: String,
    pub old_path: String,
    pub path: String,
    pub name: String,
    pub id: u32,
    pub old_storage_dir: String,
    pub storage_dir: String,
}

/// Result of [`delete_panel_folder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedFolder {
    pub group: String,
    pub path: String,
    pub name: String,
    pub storage_dir: String,
    pub deleted_panels: Vec<String>,
    pub deleted_subfolders: Vec<String>,
    pub dangling_references: Vec<String>,
}

/// Popup window metadata read directly from `PopupWindowList/PopupWindows` and each `PageListProperties`
/// (including 0-panel and empty/corrupt-named windows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopupWindowInfo {
    /// CFB storage name under `PopupWindowList` (e.g. `"UniqueName7"`).
    pub storage: String,
    /// Full CFB storage path (`…/PopupWindowList/UniqueName7`).
    pub dir: String,
    /// Decoded popup window display name (may be empty `""` if unnamed or corrupt).
    pub name: String,
    /// Entry ID in `/Services/NameServer` (`PageListProperties` `+4..8`).
    pub name_id: u32,
    /// `WindowID` (`PageListProperties` `+8..12`).
    pub window_id: u32,
    /// Popup window description (`WindowDescription`).
    pub description: String,
    /// Default top position in pixels.
    pub top: i32,
    /// Default left position in pixels.
    pub left: i32,
    /// Popup window width in pixels (`WindowWidth`).
    pub width: u32,
    /// Popup window height in pixels (`WindowHeight`).
    pub height: u32,
    /// `WindowMode`: `0` = `Persistent`, `1` = `PanelOnly`.
    pub mode: u16,
    /// `AlwaysOnTop` flag.
    pub always_on_top: bool,
    /// `WindowStyle`: `0` = `None`, `1` = `FrameOnly`, `2` = `FrameWithTitleBar`.
    pub window_style: u16,
    /// `LockOutBasePanel` flag.
    pub lock_out_base_panel: bool,
}

/// Full binary layout of `PopupWindowList/UniqueNameK/PageListProperties` (version 6,
/// verified against `PopupWindow.dll` `FUN_6156813c`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageListProps {
    pub name_id: u32,
    pub window_id: u32,
    pub description: String,
    pub top: i32,
    pub left: i32,
    pub width: u32,
    pub height: u32,
    pub mode: u16,
    pub always_on_top: u32,
    pub window_style: u16,
    pub lock_out_base_panel: u32,
    pub status_flags: u32,
    pub name: String,
    pub trailing: Vec<u8>,
}

impl PageListProps {
    pub fn parse(b: &[u8]) -> Option<Self> {
        if u32_at(b, 0) != Some(6) {
            return None;
        }
        let name_id = u32_at(b, 4)?;
        let window_id = u32_at(b, 8)?;
        let (description, mut p) = if u32_at(b, 12) == Some(0) {
            (String::new(), 16)
        } else {
            bstr_at(b, 12)?
        };
        if p + 36 > b.len() {
            return None;
        }
        let top = u32_at(b, p)? as i32;
        let left = u32_at(b, p + 4)? as i32;
        let width = u32_at(b, p + 8)?;
        let height = u32_at(b, p + 12)?;
        let mode = u16_at(b, p + 16)?;
        let always_on_top = u32_at(b, p + 18)?;
        let window_style = u16_at(b, p + 22)?;
        let lock_out_base_panel = u32_at(b, p + 24)?;
        let status_flags = u32_at(b, p + 28)?;
        let _name_len1 = u32_at(b, p + 32)?;
        p += 36;
        let (name, end) = if let Some((n, e)) = bstr_at(b, p) {
            (n, e)
        } else {
            let raw_len = u32_at(b, p)? as usize;
            if raw_len == 0 && p + 4 <= b.len() {
                (String::new(), p + 4)
            } else if raw_len >= 2 && raw_len.is_multiple_of(2) && p + 4 + raw_len <= b.len() {
                (String::new(), p + 4 + raw_len)
            } else {
                return None;
            }
        };
        if b.len() - end > 4 {
            return None;
        }
        Some(Self {
            name_id,
            window_id,
            description,
            top,
            left,
            width,
            height,
            mode,
            always_on_top,
            window_style,
            lock_out_base_panel,
            status_flags,
            name,
            trailing: b[end..].to_vec(),
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let desc_enc = bstr_bytes(&self.description);
        let name_enc = bstr_bytes(&self.name);
        let name_len = u32_at(&name_enc, 0).unwrap();
        let mut out = Vec::with_capacity(12 + desc_enc.len() + 36 + name_enc.len() + self.trailing.len());
        out.extend_from_slice(&6u32.to_le_bytes());
        out.extend_from_slice(&self.name_id.to_le_bytes());
        out.extend_from_slice(&self.window_id.to_le_bytes());
        out.extend_from_slice(&desc_enc);
        out.extend_from_slice(&(self.top as u32).to_le_bytes());
        out.extend_from_slice(&(self.left as u32).to_le_bytes());
        out.extend_from_slice(&self.width.to_le_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());
        out.extend_from_slice(&self.mode.to_le_bytes());
        out.extend_from_slice(&self.always_on_top.to_le_bytes());
        out.extend_from_slice(&self.window_style.to_le_bytes());
        out.extend_from_slice(&self.lock_out_base_panel.to_le_bytes());
        out.extend_from_slice(&self.status_flags.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&name_enc);
        if self.trailing.is_empty() {
            out.push(0);
        } else {
            out.extend_from_slice(&self.trailing);
        }
        out
    }

    pub fn mode_name(mode: u16) -> &'static str {
        match mode {
            0 => "Persistent",
            1 => "PanelOnly",
            _ => "Unknown",
        }
    }

    pub fn parse_mode(raw: &str) -> Result<u16, String> {
        match raw.trim().to_ascii_lowercase().replace(['_', '-', ' '], "").as_str() {
            "persistent" | "0" => Ok(0),
            "panelonly" | "1" => Ok(1),
            other => Err(format!("invalid popup window mode '{other}' (expected 'Persistent' or 'PanelOnly')")),
        }
    }

    pub fn style_name(style: u16) -> &'static str {
        match style {
            0 => "None",
            1 => "FrameOnly",
            2 => "FrameWithTitleBar",
            _ => "Unknown",
        }
    }

    pub fn parse_style(raw: &str) -> Result<u16, String> {
        match raw.trim().to_ascii_lowercase().replace(['_', '-', ' '], "").as_str() {
            "none" | "0" => Ok(0),
            "frameonly" | "frame" | "1" => Ok(1),
            "framewithtitlebar" | "titlebar" | "2" => Ok(2),
            other => Err(format!(
                "invalid popup window_style '{other}' (expected 'None', 'FrameOnly', or 'FrameWithTitleBar')"
            )),
        }
    }
}

/// Requested changes to a popup window's `PageListProperties`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PopupWindowEditChanges {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub top: Option<i32>,
    pub left: Option<i32>,
    pub mode: Option<u16>,
    pub always_on_top: Option<bool>,
    pub window_style: Option<u16>,
    pub lock_out_base_panel: Option<bool>,
    pub description: Option<String>,
}

/// Result of [`edit_popup_window`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditedPopupWindow {
    pub window: PopupWindowInfo,
    pub changes: Vec<String>,
    pub applied: bool,
}

/// Converts a Windows COLORREF (`0x00BBGGRR`, R in low byte) to uppercase `"RRGGBB"`.
pub fn colorref_to_rrggbb(colorref: u32) -> String {
    let r = (colorref & 0xFF) as u8;
    let g = ((colorref >> 8) & 0xFF) as u8;
    let b = ((colorref >> 16) & 0xFF) as u8;
    format!("{r:02X}{g:02X}{b:02X}")
}

/// Parses `"#RRGGBB"` or `"RRGGBB"` (case-insensitive) into Windows COLORREF (`0x00BBGGRR`).
pub fn parse_rrggbb_to_colorref(raw: &str) -> Result<u32, String> {
    let hex = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("invalid RGB color '{raw}' (expected 6 hex digits 'RRGGBB' or '#RRGGBB')"));
    }
    let r = u32::from_str_radix(&hex[0..2], 16).map_err(|e| format!("invalid red channel in '{raw}': {e}"))?;
    let g = u32::from_str_radix(&hex[2..4], 16).map_err(|e| format!("invalid green channel in '{raw}': {e}"))?;
    let b = u32::from_str_radix(&hex[4..6], 16).map_err(|e| format!("invalid blue channel in '{raw}': {e}"))?;
    Ok(r | (g << 8) | (b << 16))
}

/// Human-readable name of a panel's `PublishTo` bitmask (`EditorDocument.dll` `0x60e646d0`).
pub fn publish_to_name(v: u32) -> &'static str {
    match v {
        1 => "HMIRuntime",
        2 => "WebGate",
        3 => "All",
        _ => "Unknown",
    }
}

/// Parses a panel `PublishTo` value (`"HMIRuntime"`/`1`, `"WebGate"`/`2`, `"All"`/`3`).
pub fn parse_publish_to(raw: &str) -> Result<u32, String> {
    match raw.trim().to_ascii_lowercase().replace(['_', '-', ' '], "").as_str() {
        "hmiruntime" | "hmi" | "1" => Ok(1),
        "webgate" | "2" => Ok(2),
        "all" | "both" | "3" => Ok(3),
        other => Err(format!("invalid publish_to '{other}' (expected 'HMIRuntime', 'WebGate', or 'All')")),
    }
}

/// Full binary layout of a panel's `WindowObject` stream (version `0x0B` = 11, verified against
/// `EditorDocument.dll` `CWindowObject::Save` `FUN_60ce0652`, `CWindowObject::Load` `FUN_60ce7f37`,
/// `CWindowObject::SaveXML` `FUN_60ce4c2f`, and `CEditorDocument::Save` `FUN_60ca9909`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowObjectProps {
    pub name_id: u32,
    pub name: String,
    pub panel_id: u32,
    /// Windows COLORREF (`0x00BBGGRR`, R in low byte).
    pub back_color: u32,
    pub description: String,
    /// `PublishTo` bitmask: `1` = `HMIRuntime`, `2` = `WebGate`, `3` = `All`.
    pub publish_to: u32,
    /// Raw `FunctionKeySetting` sub-stream ending with `PFUtility` sentinel `0x1CED50DA`.
    pub function_keys_raw: Vec<u8>,
    /// 1-byte boolean flag immediately following `FunctionKeySetting` (`CWindowObject` `+0x64`).
    pub flag_after_fk: u8,
    /// Assigned `SecurityGroup` name (empty when unrestricted).
    pub security_group: String,
    /// Remaining bytes (`CWindowObject` v9-v11 tail + `CEditorDocument::Save` tail), preserved verbatim.
    pub tail_after_security: Vec<u8>,
}

impl WindowObjectProps {
    const STREAM_END_MARK: [u8; 4] = [0xDA, 0x50, 0xED, 0x1C];
    // CEditorDocument::Save writes a persisted object before the two LONGs.
    // Only use the known v1 layout, relative to the end of SecurityGroup.
    const DOCUMENT_HEADER: [u8; 17] = [
        0xff, 0x9a, 0xa1, 0xa8, 0x03, 0x57, 0x70, 0x41, 0x85, 0xa6, 0x32, 0x44, 0x57, 0xaa, 0x04, 0xfe, 0x01,
    ];
    const COUNTER_OFFSET: usize = 41;

    fn has_document_counters(&self) -> bool {
        self.tail_after_security.len() >= 53 && self.tail_after_security[16..].starts_with(&Self::DOCUMENT_HEADER)
    }

    pub fn parse(b: &[u8]) -> Option<Self> {
        if u32_at(b, 0) != Some(0x0B) {
            return None;
        }
        let name_id = u32_at(b, 4)?;
        let (name, mut p) = bstr_at(b, 8)?;
        let panel_id = u32_at(b, p)?;
        let back_color = u32_at(b, p + 4)?;
        p += 8;
        let (description, p_after_desc) = bstr_or_empty_at(b, p)?;
        p = p_after_desc;
        let publish_to = u32_at(b, p)?;
        p += 4;

        let fk_start = p;
        let (fk_end, flag_after_fk, security_group, tail_start) =
            if b.get(fk_start..fk_start + 6) == Some(&[0x00, 0x00, 0xDA, 0x50, 0xED, 0x1C]) {
                let fk_end = fk_start + 6;
                let flag = *b.get(fk_end)?;
                let (sec, tail_start) = bstr_or_empty_at(b, fk_end + 1)?;
                if b.len().saturating_sub(tail_start) < 12 {
                    return None;
                }
                (fk_end, flag, sec, tail_start)
            } else {
                let mut found = None;
                let search_from = fk_start.checked_add(2)?;
                if search_from + 4 <= b.len() {
                    for idx in search_from..=b.len() - 4 {
                        if b[idx..idx + 4] == Self::STREAM_END_MARK {
                            let fk_end = idx + 4;
                            let Some(&flag) = b.get(fk_end) else { continue };
                            if flag > 1 {
                                continue;
                            }
                            if let Some((sec, tail_start)) = bstr_or_empty_at(b, fk_end + 1) {
                                if b.len().saturating_sub(tail_start) >= 12 {
                                    found = Some((fk_end, flag, sec, tail_start));
                                    break;
                                }
                            }
                        }
                    }
                }
                found?
            };

        Some(Self {
            name_id,
            name,
            panel_id,
            back_color,
            description,
            publish_to,
            function_keys_raw: b[fk_start..fk_end].to_vec(),
            flag_after_fk,
            security_group,
            tail_after_security: b[tail_start..].to_vec(),
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let name_enc = bstr_bytes(&self.name);
        let desc_enc = bstr_bytes(&self.description);
        let sec_enc = bstr_bytes(&self.security_group);
        let mut out = Vec::with_capacity(
            20 + name_enc.len() + desc_enc.len() + self.function_keys_raw.len() + 1 + sec_enc.len() + self.tail_after_security.len(),
        );
        out.extend_from_slice(&0x0Bu32.to_le_bytes());
        out.extend_from_slice(&self.name_id.to_le_bytes());
        out.extend_from_slice(&name_enc);
        out.extend_from_slice(&self.panel_id.to_le_bytes());
        out.extend_from_slice(&self.back_color.to_le_bytes());
        out.extend_from_slice(&desc_enc);
        out.extend_from_slice(&self.publish_to.to_le_bytes());
        out.extend_from_slice(&self.function_keys_raw);
        out.push(self.flag_after_fk);
        out.extend_from_slice(&sec_enc);
        out.extend_from_slice(&self.tail_after_security);
        out
    }

    /// Resets panel-specific fields and object counters for a newly created empty panel.
    fn reset_for_empty_panel(&mut self, name_id: u32, name: &str, panel_id: u32, back_color: u32) {
        self.name_id = name_id;
        self.name = name.to_owned();
        self.panel_id = panel_id;
        self.back_color = back_color & 0x00FF_FFFF;
        self.description.clear();
        self.publish_to = 1;
        self.function_keys_raw = vec![0x00, 0x00, 0xDA, 0x50, 0xED, 0x1C];
        self.flag_after_fk = 0;
        self.security_group.clear();
        if self.tail_after_security.len() >= 12 {
            put_u32(&mut self.tail_after_security, 4, 0);
            self.tail_after_security[8..10].copy_from_slice(&0u16.to_le_bytes());
        }
        if self.has_document_counters() {
            put_u32(&mut self.tail_after_security, Self::COUNTER_OFFSET, 0);
            put_u32(&mut self.tail_after_security, 49, 0);
        }
    }
}

/// Panel properties decoded from `WindowObject` (plus `WindowEditorProperties` and `MasterPanelManagerStream`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelPropsInfo {
    pub group: String,
    pub path: String,
    pub name: String,
    pub dir: String,
    pub name_id: u32,
    pub panel_id: u32,
    /// Background color formatted as uppercase `"RRGGBB"` (e.g. `"808080"`, `"80FFFF"`).
    pub back_color: String,
    /// Raw Windows COLORREF (`0x00BBGGRR`, R in low byte) stored in `WindowObject`.
    pub back_color_raw: u32,
    pub description: String,
    pub security_group: String,
    /// `PublishTo` bitmask (`1` = `HMIRuntime`, `2` = `WebGate`, `3` = `All`).
    pub publish_to: u32,
    /// Whether the WebGate bit (`publish_to & 2 != 0`) is set.
    pub publish_to_webgate: bool,
    /// Assigned master panel `PanelID` from `MasterPanelManagerStream` (for `Base Panels`, if linked).
    pub master_panel_id: Option<u32>,
    /// Enclosing container's `NameServer` group ID (from parent `WindowEditorProperties`).
    pub parent_ns_group: Option<u32>,
}

/// Requested edits to a panel's properties (`WindowObject` + `MasterPanelManagerStream`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PanelPropsEditChanges {
    /// Background color as Windows COLORREF (`0x00BBGGRR`, masked to `0x00FF_FFFF`).
    /// Use [`parse_rrggbb_to_colorref`] to convert `"#RRGGBB"` / `"RRGGBB"` hex strings.
    pub back_color: Option<u32>,
    pub description: Option<String>,
    pub security_group: Option<String>,
    /// Enables or disables the `WebGate` bit (`0x02`) in `PublishTo` (`1`=HMIRuntime, `2`=WebGate, `3`=All).
    pub publish_to_webgate: Option<bool>,
    /// Explicit `PublishTo` value (`1` = `HMIRuntime`, `2` = `WebGate`, `3` = `All`).
    pub publish_to: Option<u32>,
    /// New `PanelID` (checked for uniqueness and valid group range; updates `WindowObject` and `MasterPanelManagerStream`).
    pub panel_id: Option<u32>,
}

/// Result of [`edit_panel_props`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditedPanelProps {
    pub panel: PanelPropsInfo,
    pub changes: Vec<String>,
    pub applied: bool,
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

fn bstr_or_empty_at(b: &[u8], o: usize) -> Option<(String, usize)> {
    if u32_at(b, o) == Some(0) {
        return Some((String::new(), o + 4));
    }
    bstr_at(b, o)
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

/// Last allocated graphical object ID in the version 11 WindowObject tail.
/// Designer may keep a higher value after deletions. Never move it backwards.
pub(crate) fn panel_object_counter(b: &[u8]) -> Option<(usize, u32)> {
    // Description, function keys and security group all have variable length.
    // Use the original byte position even when a null BSTR decodes as "".
    let props = WindowObjectProps::parse(b)?;
    if !props.has_document_counters() {
        return None;
    }
    let at = b.len() - props.tail_after_security.len() + WindowObjectProps::COUNTER_OFFSET;
    Some((at, u32_at(b, at)?))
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
    // Canonical Vijeo 6.3 layout: +46 u32 flags (0 or 4), +50 u32 len1, +54 BSTR (len2 + UTF-16LE + NUL),
    // followed by 0..=4 trailing bytes (typically 1 byte that must be preserved).
    if b.len() >= 58 {
        if let Some((name, end)) = bstr_at(b, 54) {
            if end <= b.len() && b.len() - end <= 4 {
                return Some((name_id, window_id, name, 54, end));
            }
        }
        if let Some(raw_len) = u32_at(b, 54).map(|v| v as usize) {
            if raw_len == 0 && b.len() - 58 <= 4 {
                return Some((name_id, window_id, String::new(), 54, 58));
            }
            if raw_len >= 2 && raw_len.is_multiple_of(2) {
                if let Some(end) = 58usize.checked_add(raw_len) {
                    if end <= b.len() && b.len() - end <= 4 {
                        return Some((name_id, window_id, String::new(), 54, end));
                    }
                }
            }
        }
    }
    // Fallback scan for non-standard offsets, strictly starting after +54 (never +46/+48/+50).
    for o in 55..b.len().saturating_sub(5) {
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
    // In 6.3 there are two consecutive u32 byte-length fields (+50 len1 and +54 len2).
    // At canonical offset +54, always update +50 to repair any prior len1/len2 mismatch.
    if len_at == 54 || (len_at >= 4 && u32_at(&out, len_at - 4) == Some(old_len)) {
        put_u32(&mut out, len_at - 4, new_len);
    }
    out.splice(len_at..end, enc);
    let Some((rt_nid, rt_wid, rt_name, _, rt_end)) = parse_page_list_props(&out) else {
        return Err("internal error: rewritten PageListProperties failed round-trip".into());
    };
    if rt_nid != name_id || rt_wid != window_id || rt_name != new_name || out[rt_end..] != b[end..] {
        return Err("internal error: rewritten PageListProperties round-trip mismatch".into());
    }
    Ok(out)
}

/// Extracts `…/PopupWindowList/UniqueNameK` from any path inside a popup window (including panels in subfolders).
fn popup_window_storage_dir(dir: &str) -> Option<String> {
    let (prefix, rest) = dir.split_once("/PopupWindowList/")?;
    let storage = rest.split('/').next()?;
    if storage.is_empty() {
        return None;
    }
    Some(format!("{prefix}/PopupWindowList/{storage}"))
}

/// Lists all popup windows of `target_index` directly from `PopupWindowList/PopupWindows` and each
/// `PageListProperties` (including 0-panel and empty/corrupt-named windows).
pub fn list_popup_windows(cfb: &mut Cfb, target_index: usize) -> Result<Vec<PopupWindowInfo>, String> {
    let comp = target_component_dir(cfb, target_index)?;
    let popups_dir = format!("{comp}/PopupWindowList");
    let Some(pw_raw) = crate::swx::stream(cfb, &format!("{popups_dir}/PopupWindows")) else {
        return Ok(Vec::new());
    };
    let (_, items, _) = parse_popup_list(&pw_raw)?;
    let mut out = Vec::with_capacity(items.len());
    for storage in items {
        let dir = format!("{popups_dir}/{storage}");
        let Some(props) = crate::swx::stream(cfb, &format!("{dir}/PageListProperties")) else {
            continue;
        };
        let info = if let Some(p) = PageListProps::parse(&props) {
            PopupWindowInfo {
                storage,
                dir,
                name: p.name,
                name_id: p.name_id,
                window_id: p.window_id,
                description: p.description,
                top: p.top,
                left: p.left,
                width: p.width,
                height: p.height,
                mode: p.mode,
                always_on_top: p.always_on_top != 0,
                window_style: p.window_style,
                lock_out_base_panel: p.lock_out_base_panel != 0,
            }
        } else {
            let (name_id, window_id, name) = match parse_page_list_props(&props) {
                Some((nid, wid, n, _, _)) => (nid, wid, n),
                None => (u32_at(&props, 4).unwrap_or(0), u32_at(&props, 8).unwrap_or(0), String::new()),
            };
            PopupWindowInfo {
                storage,
                dir,
                name,
                name_id,
                window_id,
                description: String::new(),
                top: 0,
                left: 0,
                width: u32_at(&props, 26).unwrap_or(0),
                height: u32_at(&props, 30).unwrap_or(0),
                mode: 1,
                always_on_top: false,
                window_style: 0,
                lock_out_base_panel: false,
            }
        };
        out.push(info);
    }
    Ok(out)
}

/// PopupWindow.dll 6.3.1.32 checks width and height separately at
/// 0x6156bc78 and 0x6156bc96. Only two models set WidthMultipleOf8DotsOnly
/// in the installed 6.3.1 TargetInfo catalog. An unknown resolution does
/// not imply the editor's 640x480 fallback is the actual target size.
pub(crate) fn validate_popup_size(
    model: Option<&str>,
    resolution: Option<&str>,
    width: Option<u32>,
    height: Option<u32>,
) -> Result<(), String> {
    let size = resolution.and_then(|r| {
        let (x, y) = r.split_once(['x', 'X'])?;
        Some((x.trim().parse::<u32>().ok()?, y.trim().parse::<u32>().ok()?))
    });
    for (label, value, max) in [
        ("width", width, size.map(|s| s.0)),
        ("height", height, size.map(|s| s.1)),
    ] {
        let Some(n) = value else { continue };
        let limit = max.filter(|m| *m >= 8).unwrap_or(8192);
        if !(8..=limit).contains(&n) {
            return Err(format!("popup {label} {n} out of range (8..={limit})"));
        }
    }
    if let Some(w) = width {
        let grid = matches!(model.unwrap_or_default().to_ascii_uppercase().as_str(), "MODEL_XBTGH2460" | "XBTGH2460" | "GP2401-T");
        if grid && w % 8 != 0 {
            return Err(format!("popup width {w} must be a multiple of 8 pixels on this target"));
        }
    }
    Ok(())
}

/// Edits geometry and window properties (`width`, `height`, `top`, `left`, `mode`, `always_on_top`,
/// `window_style`, `lock_out_base_panel`, `description`) of a popup window directly in `PageListProperties`,
/// without opening Vijeo. Resolves `window_query` by window name, `W<id>`, `UniqueNameK`, or a panel path inside it.
pub fn edit_popup_window(
    cfb: &mut Cfb,
    target_index: usize,
    window_query: &str,
    changes: &PopupWindowEditChanges,
    dry_run: bool,
) -> Result<EditedPopupWindow, String> {
    let windows = list_popup_windows(cfb, target_index)?;
    if windows.is_empty() {
        return Err("target has no popup windows".into());
    }
    let q_raw = window_query.trim();
    let q_first = q_raw.split(['\\', '/']).next().unwrap_or(q_raw).trim();
    let wid_num = q_first
        .strip_prefix('W')
        .or_else(|| q_first.strip_prefix('w'))
        .and_then(|s| s.parse::<u32>().ok());
    let matched: Vec<&PopupWindowInfo> = windows
        .iter()
        .filter(|w| {
            w.name.eq_ignore_ascii_case(q_raw)
                || w.name.eq_ignore_ascii_case(q_first)
                || w.storage.eq_ignore_ascii_case(q_first)
                || wid_num.is_some_and(|id| w.window_id == id)
        })
        .collect();
    let target = match matched.as_slice() {
        [one] => *one,
        [] => {
            let avail: Vec<String> = windows.iter().map(|w| format!("{} (W{})", w.name, w.window_id)).collect();
            let hint = vijeo_core::format_suggestions(q_first, windows.iter().map(|w| w.name.as_str()));
            return Err(format!("popup window «{window_query}» not found (available: {}){hint}", avail.join(", ")));
        }
        many => {
            let names: Vec<String> = many.iter().map(|w| format!("{} (W{}, {})", w.name, w.window_id, w.storage)).collect();
            return Err(format!("popup window «{window_query}» is ambiguous: {}", names.join(", ")));
        }
    };

    let config = crate::swx::read_targets(cfb, None);
    let target_config = config.get(target_index).ok_or("missing target configuration")?;
    validate_popup_size(target_config.model.as_deref(), target_config.resolution.as_deref(), changes.width, changes.height)?;
    if let Some(m) = changes.mode {
        if m > 1 {
            return Err(format!("invalid window mode {m} (expected 0=Persistent or 1=PanelOnly)"));
        }
    }
    if let Some(st) = changes.window_style {
        if st > 2 {
            return Err(format!("invalid window_style {st} (expected 0=None, 1=FrameOnly, or 2=FrameWithTitleBar)"));
        }
    }

    let props_path = format!("{}/PageListProperties", target.dir);
    let raw = crate::swx::stream(cfb, &props_path).ok_or("missing PageListProperties for popup window")?;
    let mut parsed = PageListProps::parse(&raw)
        .ok_or_else(|| format!("unrecognized PageListProperties format for popup window «{}»", target.name))?;

    let mut ch = Vec::new();
    if let Some(w) = changes.width {
        if parsed.width != w {
            ch.push(format!("width: {} → {w}", parsed.width));
            parsed.width = w;
        }
    }
    if let Some(h) = changes.height {
        if parsed.height != h {
            ch.push(format!("height: {} → {h}", parsed.height));
            parsed.height = h;
        }
    }
    if let Some(t) = changes.top {
        if parsed.top != t {
            ch.push(format!("top: {} → {t}", parsed.top));
            parsed.top = t;
        }
    }
    if let Some(l) = changes.left {
        if parsed.left != l {
            ch.push(format!("left: {} → {l}", parsed.left));
            parsed.left = l;
        }
    }
    if let Some(m) = changes.mode {
        if parsed.mode != m {
            ch.push(format!("mode: {} → {}", PageListProps::mode_name(parsed.mode), PageListProps::mode_name(m)));
            parsed.mode = m;
        }
    }
    if let Some(aot) = changes.always_on_top {
        let v = u32::from(aot);
        if (parsed.always_on_top != 0) != aot {
            ch.push(format!("always_on_top: {} → {aot}", parsed.always_on_top != 0));
            parsed.always_on_top = v;
        }
    }
    if let Some(st) = changes.window_style {
        if parsed.window_style != st {
            ch.push(format!(
                "window_style: {} → {}",
                PageListProps::style_name(parsed.window_style),
                PageListProps::style_name(st)
            ));
            parsed.window_style = st;
        }
    }
    if let Some(lock) = changes.lock_out_base_panel {
        let v = u32::from(lock);
        if (parsed.lock_out_base_panel != 0) != lock {
            ch.push(format!("lock_out_base_panel: {} → {lock}", parsed.lock_out_base_panel != 0));
            parsed.lock_out_base_panel = v;
        }
    }
    if let Some(desc) = &changes.description {
        if parsed.description != *desc {
            ch.push(format!("description: {:?} → {:?}", parsed.description, desc));
            parsed.description = desc.clone();
        }
    }

    if ch.is_empty() {
        return Ok(EditedPopupWindow { window: target.clone(), changes: ch, applied: false });
    }

    let encoded = parsed.encode();
    let rt = PageListProps::parse(&encoded)
        .ok_or("internal error: edited PageListProperties failed round-trip verification")?;
    if rt != parsed {
        return Err("internal error: edited PageListProperties round-trip mismatch".into());
    }

    if !dry_run {
        crate::swx::write_stream(cfb, &props_path, &encoded).map_err(|e| e.to_string())?;
    }

    let updated = PopupWindowInfo {
        storage: target.storage.clone(),
        dir: target.dir.clone(),
        name: parsed.name,
        name_id: parsed.name_id,
        window_id: parsed.window_id,
        description: parsed.description,
        top: parsed.top,
        left: parsed.left,
        width: parsed.width,
        height: parsed.height,
        mode: parsed.mode,
        always_on_top: parsed.always_on_top != 0,
        window_style: parsed.window_style,
        lock_out_base_panel: parsed.lock_out_base_panel != 0,
    };
    Ok(EditedPopupWindow { window: updated, changes: ch, applied: !dry_run })
}

/// Panels in a group or folder `dir` and, recursively, in its subfolders.
#[allow(clippy::too_many_arguments)]
fn walk(
    streams: &BTreeMap<String, &[u8]>,
    dir: &str,
    group: &'static str,
    folders: &[String],
    window: Option<&(String, u32)>,
    window_size: Option<(u32, u32)>,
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
        out.push(ScreenFile {
            group,
            folders: folders.to_vec(),
            name,
            id,
            window: window.cloned(),
            window_width: window_size.map(|(w, _)| w),
            window_height: window_size.map(|(_, h)| h),
            dir: pdir,
            objects,
        });
    }
    for folder in list("FolderList") {
        let fdir = format!("{dir}/{folder}");
        let wep_path = format!("{fdir}/WindowEditorProperties");
        let name = streams
            .get(&wep_path)
            .and_then(|b| bstr_at(b, 58).map(|(s, _)| s))
            .filter(|s| !s.is_empty())
            .or_else(|| first_string_ref(streams, &wep_path))
            .unwrap_or_else(|| folder.clone());
        let mut inner = folders.to_vec();
        inner.push(name);
        walk(streams, &fdir, group, &inner, window, window_size, count_objects, out);
    }
}

fn collect_screens(streams: &BTreeMap<String, &[u8]>, count_objects: bool) -> Vec<ScreenFile> {
    let mut out = Vec::new();
    // Target component that holds the screens (`/Targets/Target 1/Component 1`).
    let Some(comp) = streams.keys().find_map(|p| p.split_once("/WindowList/BasePanelsList/").map(|(c, _)| c.to_owned())) else { return out };
    walk(streams, &format!("{comp}/WindowList/BasePanelsList"), BASE, &[], None, None, count_objects, &mut out);
    walk(streams, &format!("{comp}/WindowList/MasterPanelsNodeStorage"), MASTER, &[], None, None, count_objects, &mut out);
    let popups = format!("{comp}/PopupWindowList");
    for w in streams.get(&format!("{popups}/PopupWindows")).map(|b| strings_in(b, 0)).unwrap_or_default() {
        let wdir = format!("{popups}/{w}");
        let Some(props) = streams.get(&format!("{wdir}/PageListProperties")) else { continue };
        let (name, wid, wsize) = if let Some(p) = PageListProps::parse(props) {
            (p.name, p.window_id, (p.width > 0 && p.height > 0).then_some((p.width, p.height)))
        } else {
            match parse_page_list_props(props) {
                Some((_, wid, n, _, _)) => (n, wid, u32_at(props, 26).zip(u32_at(props, 30)).filter(|&(w, h)| w > 0 && h > 0)),
                None => (w.clone(), u32_at(props, 8).unwrap_or_default(), None),
            }
        };
        let window = (name, wid);
        walk(streams, &wdir, POPUP, &[], Some(&window), wsize, count_objects, &mut out);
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

fn resolve_label_font_summary(labels: &hmi::LabelStorage, lang: Option<&LangTable>) -> Option<String> {
    for l in &labels.labels {
        if let Some(list) = &l.texts {
            if let Some(item) = list.items.first() {
                let lf = item.font.as_ref().unwrap_or(&item.base_font);
                let mut w = crate::widgets::bin::Writer::new();
                lf.write(&mut w);
                if let Ok(f) = shapes::Font::from_bytes(&w.o) {
                    return Some(f.summary());
                }
            }
        } else if l.string_id != u32::MAX {
            if let Some(lt) = lang {
                if let Some(bytes) = lt.font_of(l.string_id).or_else(|| lt.language_font(0)) {
                    if let Ok(f) = shapes::Font::from_bytes(&bytes) {
                        return Some(f.summary());
                    }
                }
            }
        }
    }
    None
}

/// Resolves the active font summary (`font=...`) for text-bearing widgets, if available.
fn resolved_class_font(n: &Node, lang: Option<&LangTable>) -> Option<String> {
    let data = n.class_data();
    let sum = match n.kind().as_str() {
        "Text" => {
            if let Ok(t) = shapes::Text::parse(data) {
                if let Some(f) = t
                    .languages
                    .as_ref()
                    .and_then(|ll| ll.entries.first())
                    .map(|e| e.font.as_ref().unwrap_or(&e.language_font))
                {
                    Some(f.summary())
                } else if t.string_id != u32::MAX {
                    lang.and_then(|lt| lt.font_of(t.string_id).or_else(|| lt.language_font(0)))
                        .and_then(|b| shapes::Font::from_bytes(&b).ok())
                        .map(|f| f.summary())
                } else {
                    None
                }
            } else if data.len() >= 50 && data.get(..4) == Some(&10u32.to_le_bytes()[..]) {
                let save_flags = data.get(50..54).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0);
                if save_flags & 1 == 0 {
                    let id = u32::from_le_bytes(data[46..50].try_into().unwrap());
                    if id != u32::MAX {
                        lang.and_then(|lt| lt.font_of(id).or_else(|| lt.language_font(0)))
                            .and_then(|b| shapes::Font::from_bytes(&b).ok())
                            .map(|f| f.summary())
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        }
        "Switch" => switch::Switch::parse(data).ok().and_then(|s| resolve_label_font_summary(&s.labels, lang)),
        "Lamp" => lamp::Lamp::parse(data).ok().and_then(|l| resolve_label_font_summary(&l.labels, lang)),
        "DataDisplay" => display::DataDisplay::parse(data).ok().and_then(|d| resolve_label_font_summary(&d.labels, lang)),
        "BarGraph" => crate::widgets::bargraph::BarGraph::parse(data)
            .ok()
            .and_then(|bg| resolve_label_font_summary(&bg.labels, lang)),
        "Meter" => crate::widgets::meter::Meter::parse(data)
            .ok()
            .and_then(|m| resolve_label_font_summary(&m.labels, lang)),
        _ => None,
    }?;
    Some(format!("font={sum}"))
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
/// `LangManagerData`). Handles both compiled `TagDB.<Var>` lists and uncompiled `{F,...}.{T,...}` raw links.
fn classify_offline(resolved: Vec<String>, raw_strings: Vec<String>) -> (Vec<String>, Vec<String>) {
    let mut vars: Vec<String> = Vec::new();
    let mut push_var = |v: &str| {
        let v = v.trim();
        if !v.is_empty() && !v.contains('(') && !v.contains(' ') && !vars.iter().any(|x| x == v) {
            vars.push(v.to_owned());
        }
    };
    for s in &raw_strings {
        for line in s.lines() {
            if let Some(v) = line.trim().strip_prefix("TagDB.") {
                push_var(v);
            }
        }
        if s.contains("{T,") || s.contains("{F,") {
            for v in crate::widgets::expr::extract_raw_vars(s) {
                push_var(&v);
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
        let trimmed = s.trim();
        let internal = trimmed.starts_with("TagDB.")
            || s.contains("{T,")
            || s.contains("{F,")
            || vars.iter().any(|v| v == trimmed);
        if !internal && !trimmed.is_empty() && !texts.contains(&s) {
            if s.starts_with("font=")
                || s.starts_with("numeric=")
                || s.starts_with("length=")
                || s.starts_with("interlock=")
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

pub(crate) fn node_to_panel_object(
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
            let mut raw = n.strings();
            if let Some(font_s) = resolved_class_font(n, lang) {
                raw.push(font_s);
            }
            let (s, v) = classify_offline(resolved, raw);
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

    fn alloc_id(&mut self) -> Result<u32, String> {
        self.counter = self.counter.checked_add(1).ok_or("NameServer ID space exhausted")?;
        Ok(self.counter)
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

    fn entry_name(&self, id: u32) -> Option<&str> {
        fn go(n: &NsNode, id: u32) -> Option<&str> {
            for (eid, name) in &n.entries {
                if *eid == id {
                    return Some(name.as_str());
                }
            }
            for c in &n.children {
                if let Some(hit) = go(c, id) {
                    return Some(hit);
                }
            }
            None
        }
        for r in &self.roots {
            if let Some(hit) = go(r, id) {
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
        let id = self.alloc_id()?;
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

    /// Moves an existing entry `id` to `dest_group_id` without changing its `id` or `name`.
    fn move_entry(&mut self, id: u32, dest_group_id: u32) -> Result<(), String> {
        fn take_entry(n: &mut NsNode, id: u32) -> Option<(u32, String)> {
            if let Some(pos) = n.entries.iter().position(|(eid, _)| *eid == id) {
                return Some(n.entries.remove(pos));
            }
            for c in &mut n.children {
                if let Some(hit) = take_entry(c, id) {
                    return Some(hit);
                }
            }
            None
        }
        if self.find_group_mut(dest_group_id).is_none() {
            return Err(format!("NameServer: missing destination group {dest_group_id:#x}"));
        }
        let Some(entry) = self.roots.iter_mut().find_map(|r| take_entry(r, id)) else {
            return Err(format!("NameServer: entry {id} not found"));
        };
        let dest = self.find_group_mut(dest_group_id).unwrap();
        dest.entries.push(entry);
        Ok(())
    }

    fn add_child_group(&mut self, parent_group_id: u32, folder_name: &str) -> Result<(u32, u32), String> {
        let child_group = self.alloc_id()?;
        let name_id = self.alloc_id()?;
        let parent = self.find_group_mut(parent_group_id).ok_or_else(|| format!("NameServer: missing parent group {parent_group_id:#x}"))?;
        let kind = parent.kind;
        parent.entries.push((name_id, folder_name.to_owned()));
        parent.children.push(NsNode { group: child_group, kind, entries: Vec::new(), children: Vec::new() });
        Ok((child_group, name_id))
    }

    /// Creates a child `NsNode` under `parent_group_id` (used by popup windows to hold their inner panel names)
    /// and registers `initial_panel_name` inside it. Returns `(child_group, panel_name_id)`.
    fn add_panel_group(&mut self, parent_group_id: u32, initial_panel_name: &str) -> Result<(u32, u32), String> {
        let child_group = self.alloc_id()?;
        let name_id = self.alloc_id()?;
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

/// EditorDocument 6.3.1.32 writes a kind, a length-prefixed BSTR, then
/// name ID, panel counter and 9 more bytes. Only the folder kind carries a name.
/// Locate the tail independently of the text so a damaged string can be repaired
/// without mistaking any of its bytes for the name ID.
fn folder_name_end(b: &[u8]) -> Option<usize> {
    let len = u32_at(b, 58)? as usize;
    let end = b.len().checked_sub(17)?;
    (u16_at(b, 56)? == 4 && len.is_multiple_of(2) && end.checked_sub(62)? == len).then_some(end)
}

fn wep_panel_counter_offset(b: &[u8], is_folder: bool) -> Result<usize, String> {
    if is_folder {
        let end = folder_name_end(b).ok_or("invalid folder WindowEditorProperties layout")?;
        bstr_at(b, 58).ok_or("invalid folder WindowEditorProperties name")?;
        return Ok(end + 4);
    }
    if b.len() != 79 || !matches!(u16_at(b, 56), Some(2 | 3 | 5)) || u32_at(b, 58) != Some(0) {
        return Err("unrecognized panel root WindowEditorProperties layout".into());
    }
    Ok(66)
}

fn reserve_panel_storage(cfb: &Cfb, dir: &str, items: &[String], wep: &mut [u8], counter_at: usize) -> Result<String, String> {
    let mut n = u32_at(wep, counter_at).ok_or("missing panel storage counter")?;
    loop {
        let name = format!("Panel{n}");
        n = n.checked_add(1).ok_or("panel storage counter exhausted")?;
        if !items.iter().any(|x| x.eq_ignore_ascii_case(&name)) && !cfb.exists(format!("{dir}/{name}")) {
            put_u32(wep, counter_at, n);
            return Ok(name);
        }
    }
}

/// Rewrites the folder name BSTR at `+58` in `FolderN/WindowEditorProperties`, returning `(updated_bytes, name_id)`.
/// Also recovers a folder WEP whose BSTR payload was previously corrupted at `+0x42` as long as its byte-length header
/// and 17-byte tail (`u32 name_id | u32 counter | 9 B`) remain intact.
fn rewrite_folder_wep(b: &[u8], new_name: &str) -> Result<(Vec<u8>, u32), String> {
    let name_end = folder_name_end(b).ok_or("unrecognized folder WindowEditorProperties")?;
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

/// Validates a new popup window name against Vijeo-Designer 6.3 naming convention (Error 2003):
/// non-empty, <=64 chars, printable ASCII, starts with an ASCII letter, only ASCII letters/digits/`_`,
/// no leading/trailing whitespace, and not a reserved word (`LPopupWindow` script namespace).
fn check_popup_window_identifier(name: &str) -> Result<&str, String> {
    crate::validate::identifier("new_name", name).map_err(|e| e.to_string())?;
    if vijeo_core::validate::is_reserved_word(name) {
        return Err(format!("invalid popup window name «{name}»: it is a Vijeo-Designer reserved word (Error 2003)"));
    }
    Ok(name)
}

fn format_popup_window_list(windows: &[PopupWindowInfo]) -> String {
    windows
        .iter()
        .map(|w| {
            if w.name.is_empty() {
                format!("W{} (empty) [{}]", w.window_id, w.storage)
            } else {
                format!("W{} {} [{}]", w.window_id, w.name, w.storage)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Resolves a popup window query in priority order:
/// 1. Exact display name (case-insensitive; `""` matches a unique empty/whitespace-named window),
/// 2. `W<id>` / `w<id>` or bare `<id>` matching `window_id`,
/// 3. Exact CFB storage name (case-insensitive, e.g. `UniqueName7`).
///
/// Returns `Ok(Some(info))` on unique match, `Ok(None)` if no window matches, or `Err(...)` if ambiguous.
fn match_popup_window<'a>(windows: &'a [PopupWindowInfo], query: &str) -> Result<Option<&'a PopupWindowInfo>, String> {
    let q = query.trim();

    // 1. Display name (or empty/corrupt name when query is empty/whitespace).
    if q.is_empty() {
        let hits: Vec<&PopupWindowInfo> = windows.iter().filter(|w| w.name.trim().is_empty()).collect();
        return match hits.as_slice() {
            [w] => Ok(Some(*w)),
            [] => Ok(None),
            many => Err(format!(
                "multiple unnamed popup windows exist; specify by WindowID (e.g. W{}) or storage name: {}",
                many[0].window_id,
                format_popup_window_list(&many.iter().copied().cloned().collect::<Vec<_>>())
            )),
        };
    }

    let by_name: Vec<&PopupWindowInfo> = windows
        .iter()
        .filter(|w| !w.name.is_empty() && w.name.eq_ignore_ascii_case(q))
        .collect();
    if by_name.len() == 1 {
        return Ok(Some(by_name[0]));
    }
    if by_name.len() > 1 {
        return Err(format!(
            "multiple popup windows named «{query}» exist; specify by WindowID (e.g. W{}) or storage name: {}",
            by_name[0].window_id,
            format_popup_window_list(&by_name.iter().copied().cloned().collect::<Vec<_>>())
        ));
    }

    // 2. W<id> / w<id> / <id>
    let num_part = q.strip_prefix(['W', 'w']).unwrap_or(q);
    if !num_part.is_empty() && num_part.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(id) = num_part.parse::<u32>() {
            let by_id: Vec<&PopupWindowInfo> = windows.iter().filter(|w| w.window_id == id).collect();
            if by_id.len() == 1 {
                return Ok(Some(by_id[0]));
            }
            if by_id.len() > 1 {
                return Err(format!(
                    "multiple popup windows have WindowID {id}; specify by storage name: {}",
                    format_popup_window_list(&by_id.iter().copied().cloned().collect::<Vec<_>>())
                ));
            }
        }
    }

    // 3. Exact CFB storage name (e.g. UniqueName7).
    let by_storage: Vec<&PopupWindowInfo> = windows.iter().filter(|w| w.storage.eq_ignore_ascii_case(q)).collect();
    if by_storage.len() == 1 {
        return Ok(Some(by_storage[0]));
    }

    Ok(None)
}

fn contains_identifier(src: &str, ident: &str) -> bool {
    if ident.is_empty() {
        return false;
    }
    let bytes = src.as_bytes();
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut start = 0;
    while let Some(pos) = src[start..].find(ident) {
        let abs = start + pos;
        let end = abs + ident.len();
        let left_ok = abs == 0 || !is_ident(bytes[abs - 1]);
        let right_ok = end == bytes.len() || !is_ident(bytes[end]);
        if left_ok && right_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

/// Scans extracted scripts in `target_index` (global actions, panel actions, switch scripts) for
/// identifier references to a popup window name (`LPopupWindow`, e.g. `Modo.open()`).
pub fn popup_window_script_references(cfb: &mut Cfb, target_index: usize, window_name: &str) -> Vec<String> {
    let window_name = window_name.trim();
    if window_name.is_empty() {
        return Vec::new();
    }
    let streams: BTreeMap<String, Vec<u8>> = crate::vdz::target_streams_matching(cfb, target_index, |p| {
        p.ends_with("/ActionsManagerStream")
            || p.ends_with("/GraphicalObject")
            || p.ends_with("/WindowList")
            || p.ends_with("/FolderList")
            || p.ends_with("/WindowObject")
            || p.ends_with("/WindowEditorProperties")
            || p.ends_with("/PopupWindows")
            || p.ends_with("/PageListProperties")
    })
    .into_iter()
    .collect();
    let mut hits: Vec<String> = crate::actions::extract_scripts(&streams)
        .into_iter()
        .filter(|s| contains_identifier(&s.source, window_name))
        .map(|s| s.location)
        .collect();
    hits.sort();
    hits.dedup();
    hits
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
    // Also check SecurityManagerStream logout / secured-object panel references.
    if let Ok(subs) = crate::subsystems::read_subsystems(cfb, target_index) {
        if let Some(cfg) = subs.security.config {
            for (label, pid) in [
                ("Security › Logout (Secured Panel)", cfg.secured_panel_id),
                ("Security › Logout (Unsecured Panel)", cfg.unsecured_panel_id),
                ("Security › Secured Object Touch Panel", cfg.secured_object_panel_id),
            ] {
                if let Some(pid) = pid {
                    if panel_ids.contains(&pid) {
                        refs.push(format!("{label} (P{pid})"));
                    }
                }
            }
        }
    }
    refs.sort();
    refs.dedup();
    refs
}

/// Renames (or repairs an empty/corrupt name on) a popup window directly in `.SwxCF`, without opening Vijeo.
/// Supports multi-panel, 0-panel, subfolder-containing, and empty/corrupt-named popup windows.
/// `window` may be the display name, `W<window_id>` / `<window_id>`, CFB storage name (`UniqueNameK`),
/// or `""` when a unique unnamed popup window exists. `WindowID` and inner `PanelID`s remain unchanged.
pub fn rename_popup_window(
    cfb: &mut Cfb,
    target_index: usize,
    window: &str,
    new_name: &str,
) -> Result<RenamedScreen, String> {
    let new_name = check_popup_window_identifier(new_name)?;
    let windows = list_popup_windows(cfb, target_index)?;
    let target = match match_popup_window(&windows, window)? {
        Some(w) => w.clone(),
        None => {
            if windows.is_empty() {
                return Err(format!("popup window «{window}» does not exist: the target has no popup windows"));
            }
            let hint = vijeo_core::format_suggestions(
                window.trim(),
                windows.iter().filter(|w| !w.name.is_empty()).map(|w| w.name.clone()),
            );
            return Err(format!(
                "popup window «{window}» not found (available: {}){hint}",
                format_popup_window_list(&windows)
            ));
        }
    };

    if windows
        .iter()
        .any(|w| w.storage != target.storage && !w.name.is_empty() && w.name.eq_ignore_ascii_case(new_name))
    {
        return Err(format!("a popup window named «{new_name}» already exists"));
    }

    let props_path = format!("{}/PageListProperties", target.dir);
    let raw = crate::swx::stream(cfb, &props_path).ok_or("missing PageListProperties for popup window")?;
    let (orig_name_id, win_id, parsed_name, len_at, _) =
        parse_page_list_props(&raw).ok_or("unrecognized PageListProperties")?;
    let mut ns = load_ns(cfb)?;

    let len1_ok = len_at != 54 || u32_at(&raw, 50) == u32_at(&raw, 54);
    let bstr_ok = bstr_at(&raw, len_at).is_some();
    let ns_ok = orig_name_id != 0 && ns.entry_name(orig_name_id) == Some(new_name);
    if parsed_name == new_name && len1_ok && bstr_ok && ns_ok {
        return Err(format!("popup window «{new_name}» is already named that"));
    }

    let final_name_id = if orig_name_id == 0 {
        let comp = target_component_dir(cfb, target_index)?;
        let pwp_path = format!("{comp}/PopupWindowList/PopupWindowsProperties");
        let pwp = crate::swx::stream(cfb, &pwp_path).ok_or_else(|| format!("missing {pwp_path}"))?;
        let popup_ns_group = u32_at(&pwp, 0).ok_or("PopupWindowsProperties missing NameServer group")?;
        ns.add_entry(popup_ns_group, new_name)?
    } else {
        if !ns.rename_entry(orig_name_id, new_name) {
            let label = if target.name.is_empty() {
                target.storage.as_str()
            } else {
                target.name.as_str()
            };
            return Err(format!("NameServer does not contain entry {orig_name_id} for popup window «{label}»"));
        }
        orig_name_id
    };

    let updated = rewrite_page_list_props(&raw, final_name_id, win_id, new_name)?;
    crate::swx::write_stream(cfb, &props_path, &updated).map_err(|e| e.to_string())?;
    save_ns(cfb, &ns)?;

    let old_path = if target.name.is_empty() {
        target.storage
    } else {
        target.name
    };
    Ok(RenamedScreen {
        group: POPUP.to_owned(),
        old_path,
        path: new_name.to_owned(),
        name: new_name.to_owned(),
        id: win_id,
    })
}

/// Renames a base panel, master panel, or popup window (or inner popup panel) directly in `.SwxCF`,
/// without opening Vijeo. `PanelID`/`WindowID` stays unchanged, so actions opening it remain valid.
pub fn rename_panel(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    panel: &str,
    new_name: &str,
) -> Result<RenamedScreen, String> {
    rename_panel_with_kind(cfb, target_index, group, false, panel, new_name)
}

/// Like [`rename_panel`], with an explicit `popup_window` flag (e.g. from `kind: "popup"`).
/// When `popup_window` is `true` and `panel` has no `\`/`/` separator, dispatches directly to
/// [`rename_popup_window`]. When `panel` contains `\`/`/`, renames the inner popup panel.
pub fn rename_panel_with_kind(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    popup_window: bool,
    panel: &str,
    new_name: &str,
) -> Result<RenamedScreen, String> {
    let has_sep = panel.contains('\\') || panel.contains('/');
    if popup_window && !has_sep {
        return rename_popup_window(cfb, target_index, panel, new_name);
    }

    let g_filter = match group {
        Some(g) => Some(norm_group(g).ok_or_else(|| format!("invalid group «{g}» (base, master, or popup)"))?),
        None => None,
    };

    let all = list_screens(cfb, target_index, false);

    if !has_sep && matches!(g_filter, Some(POPUP) | None) {
        let windows = list_popup_windows(cfb, target_index)?;
        if let Some(pw) = match_popup_window(&windows, panel)? {
            if g_filter == Some(POPUP) {
                return rename_popup_window(cfb, target_index, panel, new_name);
            }
            let colliding_panels: Vec<&ScreenFile> = all
                .iter()
                .filter(|s| !panel.trim().is_empty() && s.name.eq_ignore_ascii_case(panel.trim()))
                .collect();
            if colliding_panels.is_empty() {
                return rename_popup_window(cfb, target_index, panel, new_name);
            }
            let win_label = if pw.name.is_empty() {
                format!("W{} [{}]", pw.window_id, pw.storage)
            } else {
                format!("«{}» (W{})", pw.name, pw.window_id)
            };
            let panel_list: Vec<String> = colliding_panels.iter().map(|s| format!("{} ({})", s.path(), s.group)).collect();
            return Err(format!(
                "«{panel}» matches both popup window {win_label} and panel(s) {}; pass kind=\"popup\" (or group=\"Popup Windows\") to rename the popup window, or specify the full panel path / group to rename the panel",
                panel_list.join(", ")
            ));
        }
    }

    let new_name = check_screen_identifier(new_name)?;
    let target = match find_screen(&all, group, panel) {
        Ok(s) => s.clone(),
        Err(orig_err) if has_sep && matches!(g_filter, Some(POPUP) | None) => {
            // Allow addressing inner popup panels by `W<id>\Panel` or `UniqueNameK\Panel` (useful when window is unnamed).
            let norm = panel.trim().replace('/', "\\");
            let norm = norm.trim_matches('\\');
            if let Some((win_q, rest)) = norm.split_once('\\') {
                let windows = list_popup_windows(cfb, target_index)?;
                if let Some(pw) = match_popup_window(&windows, win_q)? {
                    let prefix = format!("{}/", pw.dir);
                    let in_win: Vec<&ScreenFile> = all.iter().filter(|s| s.group == POPUP && s.dir.starts_with(&prefix)).collect();
                    let by_rel: Vec<&ScreenFile> = in_win
                        .iter()
                        .copied()
                        .filter(|s| {
                            let mut parts = s.folders.clone();
                            parts.push(s.name.clone());
                            parts.join("\\").eq_ignore_ascii_case(rest) || s.name.eq_ignore_ascii_case(rest)
                        })
                        .collect();
                    if by_rel.len() == 1 {
                        by_rel[0].clone()
                    } else {
                        return Err(orig_err);
                    }
                } else {
                    return Err(orig_err);
                }
            } else {
                return Err(orig_err);
            }
        }
        Err(err) => return Err(err),
    };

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
    let has_sep = panel.contains('\\') || panel.contains('/');
    let g_filter = match group {
        Some(g) => Some(norm_group(g).ok_or_else(|| format!("invalid group «{g}» (base, master, or popup)"))?),
        None => None,
    };

    // Resolve popup window deletion directly via `list_popup_windows` (handles multi-panel, 0-panel, and subfolder-containing windows).
    if !has_sep && matches!(g_filter, Some(POPUP) | None) {
        let windows = list_popup_windows(cfb, target_index)?;
        if let Some(pw) = match_popup_window(&windows, panel)? {
            let panel_collision = g_filter.is_none()
                && all.iter().any(|s| !panel.trim().is_empty() && s.name.eq_ignore_ascii_case(panel.trim()));
            if !panel_collision {
                let prefix = format!("{}/", pw.dir);
                let check_ids: Vec<u32> = all
                    .iter()
                    .filter(|s| s.group == POPUP && s.dir.starts_with(&prefix))
                    .map(|s| s.id)
                    .collect();
                let refs = panel_id_references(cfb, target_index, &check_ids);
                let win_label = if pw.name.is_empty() { pw.storage.clone() } else { pw.name.clone() };
                if !refs.is_empty() && !force {
                    return Err(format!(
                        "«{win_label}» is referenced in {} location(s): {} (pass force=true to delete anyway)",
                        refs.len(),
                        refs.join("; ")
                    ));
                }
                let mut ns = load_ns(cfb)?;
                let (popups_dir, storage_name) = pw.dir.rsplit_once('/').ok_or("invalid PopupWindowList path")?;
                if let Some(props) = crate::swx::stream(cfb, &format!("{}/PageListProperties", pw.dir)) {
                    if let Some((nid, _, _, _, _)) = parse_page_list_props(&props) {
                        ns.remove_entry(nid);
                    }
                }
                if let Some(wep) = crate::swx::stream(cfb, &format!("{}/WindowEditorProperties", pw.dir)) {
                    if let Some(grp) = u32_at(&wep, 0) {
                        ns.remove_group(grp);
                    }
                }
                for s in all.iter().filter(|s| s.dir.starts_with(&prefix)) {
                    if let Some(wo) = crate::swx::stream(cfb, &format!("{}/WindowObject", s.dir)) {
                        if let Some((nid, _, _, _)) = parse_window_object(&wo) {
                            ns.remove_entry(nid);
                        }
                    }
                }
                let pw_path = format!("{popups_dir}/PopupWindows");
                let pw_raw = crate::swx::stream(cfb, &pw_path).ok_or("missing PopupWindows")?;
                let (pw_prefix, mut items, tail) = parse_popup_list(&pw_raw)?;
                items.retain(|x| x != storage_name);
                crate::swx::write_stream(cfb, &pw_path, &encode_popup_list(pw_prefix, &items, &tail))
                    .map_err(|e| e.to_string())?;
                cfb.remove_storage_all(&pw.dir).map_err(|e| format!("failed to remove {}: {e}", pw.dir))?;
                save_ns(cfb, &ns)?;
                return Ok(DeletedScreen {
                    group: POPUP.to_owned(),
                    path: win_label.clone(),
                    name: win_label,
                    id: pw.window_id,
                    dangling_references: refs,
                });
            }
        }
    }

    let target = find_screen(&all, group, panel)?.clone();

    let deleting_popup_window = target.group == POPUP
        && target.window.as_ref().is_some_and(|(wn, _)| !wn.is_empty() && wn.eq_ignore_ascii_case(panel.trim()));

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
        let wdir = popup_window_storage_dir(&target.dir).ok_or("invalid popup path")?;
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

/// Resolves (and optionally creates) `folder_path` under an arbitrary root container (`BasePanelsList`,
/// `MasterPanelsNodeStorage`, or `PopupWindowList/UniqueNameK`), returning
/// `(storage_dir, is_folder, resolved_folder_names)`.
fn resolve_or_create_folder_under(
    cfb: &mut Cfb,
    root_dir: &str,
    folder_path: &str,
    create_missing: bool,
) -> Result<(String, bool, Vec<String>), String> {
    let segs: Vec<&str> = folder_path.trim().split(['\\', '/']).map(str::trim).filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        return Ok((root_dir.to_owned(), false, Vec::new()));
    }
    let mut cur_dir = root_dir.to_owned();
    let mut resolved = Vec::with_capacity(segs.len());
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
                        hit = Some((fdir, fname));
                        break;
                    }
                }
            }
        }
        if let Some((fdir, fname)) = hit {
            cur_dir = fdir;
            resolved.push(fname);
            continue;
        }
        if !create_missing {
            return Err(format!("panel folder «{seg}» does not exist in «{folder_path}»"));
        }
        // Create a new FolderN under cur_dir.
        let mut next_idx = folders
            .iter()
            .filter_map(|s| s.strip_prefix("Folder").and_then(|n| n.parse::<u32>().ok()))
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);
        while cfb.exists(format!("{cur_dir}/Folder{next_idx}")) {
            next_idx += 1;
        }
        let new_storage = format!("Folder{next_idx}");
        let new_dir = format!("{cur_dir}/{new_storage}");
        let parent_wep = crate::swx::stream(cfb, &format!("{cur_dir}/WindowEditorProperties"))
            .ok_or_else(|| format!("missing WindowEditorProperties in {cur_dir}"))?;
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
        resolved.push(seg.to_owned());
    }
    Ok((cur_dir, true, resolved))
}

/// Resolves (and optionally creates) `folder_path` under `BasePanelsList`, returning its storage path
/// (`…/BasePanelsList/Folder0/...`) and whether it is a folder (`true`) or the root (`false`).
fn resolve_or_create_folder(cfb: &mut Cfb, comp: &str, folder_path: &str, create_missing: bool) -> Result<(String, bool), String> {
    let base_dir = format!("{comp}/WindowList/BasePanelsList");
    let (dir, is_folder, _) = resolve_or_create_folder_under(cfb, &base_dir, folder_path, create_missing)?;
    Ok((dir, is_folder))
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
                    let (wname, wid) = match parse_page_list_props(&props) {
                        Some((_, wid, n, _, _)) => (n, wid),
                        None => (w.clone(), u32_at(&props, 8).unwrap_or_default()),
                    };
                    let wid_match = segs[0]
                        .strip_prefix(['W', 'w'])
                        .and_then(|s| s.parse::<u32>().ok())
                        .is_some_and(|id| id == wid);
                    if (!wname.is_empty() && wname.eq_ignore_ascii_case(segs[0])) || w.eq_ignore_ascii_case(segs[0]) || wid_match {
                        matched = Some((wdir, if wname.is_empty() { w.clone() } else { wname }));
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

mod clone_options;
pub use clone_options::configure_clone;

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
    let new_storage = reserve_panel_storage(cfb, dest_dir, &wl_items, &mut wep, counter_at)?;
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
    let component = crate::panel_ops::comp_dir_of(src_dir);
    let mut styles = None;
    let mut cloned_go: Option<Vec<u8>> = None;
    let mut updated_lang: Option<(String, Vec<u8>)> = None;
    if !empty {
        if let Some((_, go_bytes)) = src_streams
            .iter()
            .find(|(p, _)| p.strip_prefix(&src_prefix) == Some("GraphicalObject"))
        {
            if !go_bytes.is_empty() {
                let mut po = PanelObjects::parse(go_bytes)?;
                let mut registry = crate::panel_ops::native_parts::NativeParts::load(cfb, &component)?;
                for (_, node) in &po.objects {
                    registry.copy_node(None, &mut node.clone()).map_err(|e| format!("Cannot clone '{}': {e}", node.name()))?;
                }
                styles = Some(registry);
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

    if let Some(registry) = styles { registry.commit(cfb, &component)?; }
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
        if node_count > b.len() / 5 {
            return Err("Invalid MasterPanelManagerStream node count".into());
        }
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
        if link_count > b.len() / 13 {
            return Err("Invalid MasterPanelManagerStream link count".into());
        }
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

    pub fn rename_base_id(&mut self, old_id: u32, new_id: u32) -> bool {
        let mut changed = false;
        for n in &mut self.nodes {
            if let MasterPanelNode::Base(id) = n {
                if *id == old_id {
                    *id = new_id;
                    changed = true;
                }
            }
        }
        for l in &mut self.links {
            if l.base_id == old_id {
                l.base_id = new_id;
                changed = true;
            }
        }
        changed
    }

    pub fn rename_master_id(&mut self, old_id: u32, new_id: u32) -> bool {
        let mut changed = false;
        for n in &mut self.nodes {
            if let MasterPanelNode::Master { id, .. } = n {
                if *id == old_id {
                    *id = new_id;
                    changed = true;
                }
            }
        }
        for l in &mut self.links {
            if l.master_id == old_id {
                l.master_id = new_id;
                changed = true;
            }
        }
        changed
    }

    pub fn remove_base_panel(&mut self, panel_id: u32) -> bool {
        let before_n = self.nodes.len();
        let before_l = self.links.len();
        self.nodes.retain(|n| !matches!(n, MasterPanelNode::Base(id) if *id == panel_id));
        self.links.retain(|l| l.base_id != panel_id);
        self.nodes.len() != before_n || self.links.len() != before_l
    }

    pub fn remove_master_panel(&mut self, master_id: u32) -> bool {
        let before_n = self.nodes.len();
        let before_l = self.links.len();
        self.nodes.retain(|n| !matches!(n, MasterPanelNode::Master { id, .. } if *id == master_id));
        self.links.retain(|l| l.master_id != master_id);
        self.nodes.len() != before_n || self.links.len() != before_l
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
    out.extend_from_slice(&0u32.to_le_bytes()); // +46: flags (0 default)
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
    let existing_windows = list_popup_windows(cfb, target_index)?;
    if existing_windows
        .iter()
        .any(|w| !w.name.is_empty() && w.name.eq_ignore_ascii_case(name))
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

    // Default popup dimensions: inherit from an existing popup window if present, else 120x60 (safe on all HMI resolutions).
    let (width, height) = existing_windows
        .iter()
        .find_map(|w| {
            let raw = crate::swx::stream(cfb, &format!("{}/PageListProperties", w.dir))?;
            let (w, h) = (u32_at(&raw, 26)?, u32_at(&raw, 30)?);
            (w >= 32 && h >= 32).then_some((w, h))
        })
        .unwrap_or((120, 60));

    let mut storage_num = u32_at(&pwp, 25).ok_or("missing popup storage counter")?;
    while pw_items.iter().any(|x| x == &format!("UniqueName{storage_num}")) {
        storage_num = storage_num.checked_add(1).ok_or("popup storage counter exhausted")?;
    }
    let unique_name = format!("UniqueName{storage_num}");
    put_u32(&mut pwp, 25, storage_num.checked_add(1).ok_or("popup storage counter exhausted")?);

    let new_window_id = existing_windows
        .iter()
        .map(|w| w.window_id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .filter(|id| *id <= 8999)
        .ok_or("popup window ID out of range (1..=8999)")?;
    let new_panel_id = all
        .iter()
        .filter(|s| s.group == POPUP)
        .map(|s| s.id)
        .max()
        .unwrap_or(10_000)
        .checked_add(1)
        .filter(|id| (10_001..=999_999).contains(id))
        .ok_or("popup panel ID out of range (10001..=999999)")?;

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

// ---------------------------------------------------------------------------------------------------------------
// Offline panel properties (read/edit), master panel creation, panel move, and folder delete
// ---------------------------------------------------------------------------------------------------------------

/// Resolves a panel query across `Base Panels`, `Master Panels`, or `Popup Windows`, also supporting
/// `W<id>\Panel` and `UniqueNameK\Panel` prefixes for popup windows (including unnamed popups).
fn resolve_panel_query(
    cfb: &mut Cfb,
    target_index: usize,
    all: &[ScreenFile],
    group: Option<&str>,
    panel_query: &str,
) -> Result<ScreenFile, String> {
    let g_filter = match group {
        Some(g) => Some(norm_group(g).ok_or_else(|| format!("invalid group «{g}» (base, master, or popup)"))?),
        None => None,
    };
    match find_screen(all, group, panel_query) {
        Ok(s) => Ok(s.clone()),
        Err(orig_err) if (panel_query.contains('\\') || panel_query.contains('/')) && matches!(g_filter, Some(POPUP) | None) => {
            let norm = panel_query.trim().replace('/', "\\");
            let norm = norm.trim_matches('\\');
            if let Some((win_q, rest)) = norm.split_once('\\') {
                let windows = list_popup_windows(cfb, target_index)?;
                if let Some(pw) = match_popup_window(&windows, win_q)? {
                    let prefix = format!("{}/", pw.dir);
                    let in_win: Vec<&ScreenFile> = all.iter().filter(|s| s.group == POPUP && s.dir.starts_with(&prefix)).collect();
                    let by_rel: Vec<&ScreenFile> = in_win
                        .iter()
                        .copied()
                        .filter(|s| {
                            let mut parts = s.folders.clone();
                            parts.push(s.name.clone());
                            parts.join("\\").eq_ignore_ascii_case(rest) || s.name.eq_ignore_ascii_case(rest)
                        })
                        .collect();
                    if by_rel.len() == 1 {
                        return Ok(by_rel[0].clone());
                    }
                }
            }
            Err(orig_err)
        }
        Err(err) => Err(err),
    }
}

fn build_panel_props_info(
    cfb: &mut Cfb,
    target_index: usize,
    screen: &ScreenFile,
    wo: &WindowObjectProps,
) -> PanelPropsInfo {
    let parent_ns_group = screen
        .dir
        .rsplit_once('/')
        .and_then(|(parent, _)| crate::swx::stream(cfb, &format!("{parent}/WindowEditorProperties")))
        .and_then(|wep| u32_at(&wep, 0));
    let master_panel_id = if screen.group == BASE {
        MasterPanelManager::load(cfb, target_index)
            .ok()
            .and_then(|(_, mpm)| mpm.master_of(wo.panel_id))
    } else {
        None
    };
    PanelPropsInfo {
        group: screen.group.to_owned(),
        path: screen.path(),
        name: wo.name.clone(),
        dir: screen.dir.clone(),
        name_id: wo.name_id,
        panel_id: wo.panel_id,
        back_color: colorref_to_rrggbb(wo.back_color),
        back_color_raw: wo.back_color,
        description: wo.description.clone(),
        security_group: wo.security_group.clone(),
        publish_to: wo.publish_to,
        publish_to_webgate: (wo.publish_to & 2) != 0,
        master_panel_id,
        parent_ns_group,
    }
}

/// Reads a panel's properties (`back_color`, `description`, `security_group`, `publish_to` / `publish_to_webgate`,
/// `panel_id`, `master_panel_id`) directly from `WindowObject` (works on Base, Master, and Popup panels).
pub fn read_panel_props(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    panel_query: &str,
) -> Result<PanelPropsInfo, String> {
    let all = list_screens(cfb, target_index, false);
    let target = resolve_panel_query(cfb, target_index, &all, group, panel_query)?;
    let wo_path = format!("{}/WindowObject", target.dir);
    let raw = crate::swx::stream(cfb, &wo_path).ok_or_else(|| format!("missing WindowObject for «{}»", target.path()))?;
    let parsed = WindowObjectProps::parse(&raw)
        .ok_or_else(|| format!("unrecognized WindowObject format for «{}»", target.path()))?;
    Ok(build_panel_props_info(cfb, target_index, &target, &parsed))
}

/// Edits panel properties (`back_color`, `description`, `security_group`, `publish_to` / `publish_to_webgate`,
/// `panel_id`) directly in `WindowObject` (and `MasterPanelManagerStream` when changing `panel_id`),
/// with strict binary round-trip verification before writing.
pub fn edit_panel_props(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    panel_query: &str,
    changes: &PanelPropsEditChanges,
    dry_run: bool,
) -> Result<EditedPanelProps, String> {
    let all = list_screens(cfb, target_index, false);
    let target = resolve_panel_query(cfb, target_index, &all, group, panel_query)?;

    if let Some(pub_v) = changes.publish_to {
        if !(1..=3).contains(&pub_v) {
            return Err(format!("invalid publish_to {pub_v} (expected 1=HMIRuntime, 2=WebGate, or 3=All)"));
        }
        if let Some(wg) = changes.publish_to_webgate {
            if ((pub_v & 2) != 0) != wg {
                return Err(format!(
                    "conflicting publish_to ({}) and publish_to_webgate ({wg})",
                    publish_to_name(pub_v)
                ));
            }
        }
    }

    if let Some(new_id) = changes.panel_id {
        match target.group {
            BASE if !(1..=9_999).contains(&new_id) => {
                return Err(format!("base panel_id {new_id} out of range (expected 1..=9999)"));
            }
            POPUP if !(10_001..=999_999).contains(&new_id) => {
                return Err(format!("popup panel_id {new_id} out of range (expected 10001..=999999)"));
            }
            MASTER if new_id < 1_000_001 => {
                return Err(format!("master panel_id {new_id} out of range (expected >= 1000001)"));
            }
            _ => {}
        }
        if let Some(other) = all.iter().find(|s| s.dir != target.dir && s.id == new_id) {
            return Err(format!(
                "PanelID {new_id} is already used by «{}» ({})",
                other.path(),
                other.group
            ));
        }
    }

    let wo_path = format!("{}/WindowObject", target.dir);
    let raw = crate::swx::stream(cfb, &wo_path).ok_or_else(|| format!("missing WindowObject for «{}»", target.path()))?;
    let mut parsed = WindowObjectProps::parse(&raw)
        .ok_or_else(|| format!("unrecognized WindowObject format for «{}»", target.path()))?;

    let old_panel_id = parsed.panel_id;
    let mut ch = Vec::new();

    if let Some(bc) = changes.back_color {
        let masked = bc & 0x00FF_FFFF;
        if parsed.back_color != masked {
            ch.push(format!(
                "back_color: #{} → #{}",
                colorref_to_rrggbb(parsed.back_color),
                colorref_to_rrggbb(masked)
            ));
            parsed.back_color = masked;
        }
    }

    if let Some(desc) = &changes.description {
        if parsed.description != *desc {
            ch.push(format!("description: {:?} → {:?}", parsed.description, desc));
            parsed.description = desc.clone();
        }
    }

    if let Some(sec) = &changes.security_group {
        if parsed.security_group != *sec {
            ch.push(format!("security_group: {:?} → {:?}", parsed.security_group, sec));
            parsed.security_group = sec.clone();
        }
    }

    let desired_pub = if let Some(v) = changes.publish_to {
        Some(v)
    } else if let Some(wg) = changes.publish_to_webgate {
        let next = if wg {
            if parsed.publish_to == 0 { 3 } else { parsed.publish_to | 2 }
        } else {
            let cleared = parsed.publish_to & !2;
            if cleared == 0 { 1 } else { cleared }
        };
        Some(next)
    } else {
        None
    };

    if let Some(pub_v) = desired_pub {
        if parsed.publish_to != pub_v {
            ch.push(format!(
                "publish_to: {} → {}",
                publish_to_name(parsed.publish_to),
                publish_to_name(pub_v)
            ));
            parsed.publish_to = pub_v;
        }
    }

    let mut panel_id_changed = false;
    if let Some(new_id) = changes.panel_id {
        if parsed.panel_id != new_id {
            ch.push(format!("panel_id: P{} → P{new_id}", parsed.panel_id));
            parsed.panel_id = new_id;
            panel_id_changed = true;
        }
    }

    if ch.is_empty() {
        let info = build_panel_props_info(cfb, target_index, &target, &parsed);
        return Ok(EditedPanelProps { panel: info, changes: ch, applied: false });
    }

    // Strict binary round-trip verification of edited WindowObject before mutating CFB.
    let encoded = parsed.encode();
    let rt = WindowObjectProps::parse(&encoded)
        .ok_or("internal error: edited WindowObject failed round-trip verification")?;
    if rt != parsed {
        return Err("internal error: edited WindowObject round-trip mismatch".into());
    }

    // Prepare updated MasterPanelManagerStream if PanelID changed on a Base or Master panel.
    let mut updated_mpm: Option<(String, Vec<u8>)> = None;
    if panel_id_changed && matches!(target.group, BASE | MASTER) {
        if let Ok((mpm_path, mut mpm)) = MasterPanelManager::load(cfb, target_index) {
            let mutated = match target.group {
                BASE => mpm.rename_base_id(old_panel_id, parsed.panel_id),
                MASTER => mpm.rename_master_id(old_panel_id, parsed.panel_id),
                _ => false,
            };
            if mutated {
                let mpm_bytes = mpm.encode();
                let mpm_rt = MasterPanelManager::parse(&mpm_bytes)
                    .map_err(|e| format!("internal error: edited MasterPanelManagerStream failed round-trip: {e}"))?;
                if mpm_rt != mpm {
                    return Err("internal error: edited MasterPanelManagerStream round-trip mismatch".into());
                }
                updated_mpm = Some((mpm_path, mpm_bytes));
            }
        }
    }

    if !dry_run {
        crate::swx::write_stream(cfb, &wo_path, &encoded).map_err(|e| e.to_string())?;
        if let Some((mpm_path, mpm_bytes)) = updated_mpm {
            crate::swx::write_stream(cfb, &mpm_path, &mpm_bytes).map_err(|e| e.to_string())?;
        }
    }

    let mut updated_screen = target;
    updated_screen.id = parsed.panel_id;
    let info = build_panel_props_info(cfb, target_index, &updated_screen, &parsed);
    Ok(EditedPanelProps { panel: info, changes: ch, applied: !dry_run })
}

/// Creates a clean empty master panel named `name` under `WindowList/MasterPanelsNodeStorage`
/// (optionally inside `folder`, creating missing subfolders), updating `WindowList`, `WindowObject`,
/// `WindowEditorProperties`, `GraphicalObject`, `StatusFlags`, `/Services/NameServer`, and
/// `MasterPanelManagerStream`. Works both on targets with existing master panels and targets with 0 master panels.
pub fn create_master_panel(
    cfb: &mut Cfb,
    target_index: usize,
    name: &str,
    folder: Option<&str>,
) -> Result<CreatedScreen, String> {
    let name = check_screen_identifier(name)?;
    let all = list_screens(cfb, target_index, false);
    if all.iter().any(|s| s.group == MASTER && s.name.eq_ignore_ascii_case(name)) {
        return Err(format!("a master panel named «{name}» already exists"));
    }

    let comp = target_component_dir(cfb, target_index)?;
    let master_root = format!("{comp}/WindowList/MasterPanelsNodeStorage");
    if crate::swx::stream(cfb, &format!("{master_root}/WindowEditorProperties")).is_none() {
        return Err(format!("target is missing {master_root}/WindowEditorProperties"));
    }

    // Pick a template panel (prefer an existing master panel, fallback to any base panel).
    let template = all
        .iter()
        .find(|s| s.group == MASTER)
        .or_else(|| all.iter().find(|s| s.group == BASE))
        .ok_or("target has no existing panel to use as WindowObject template")?;
    let template_wo_raw = crate::swx::stream(cfb, &format!("{}/WindowObject", template.dir))
        .ok_or("template panel is missing WindowObject")?;
    let mut wo = WindowObjectProps::parse(&template_wo_raw)
        .ok_or("template panel has unrecognized WindowObject format")?;
    let template_ver = crate::swx::stream(cfb, &format!("{}/Version", template.dir))
        .unwrap_or_else(|| 14u32.to_le_bytes().to_vec());
    let template_tab = crate::swx::stream(cfb, &format!("{}/TabGroup", template.dir))
        .unwrap_or_else(|| vec![1, 0, 0, 0, 0, 0, 0]);

    let (dest_dir, is_folder, resolved_folders) = match folder.map(str::trim).filter(|s| !s.is_empty()) {
        Some(f) => resolve_or_create_folder_under(cfb, &master_root, f, true)?,
        None => (master_root, false, Vec::new()),
    };

    let wep_path = format!("{dest_dir}/WindowEditorProperties");
    let mut wep = crate::swx::stream(cfb, &wep_path).ok_or_else(|| format!("missing {wep_path}"))?;
    let dest_ns_group = u32_at(&wep, 0).ok_or("WindowEditorProperties missing NameServer group")?;
    let counter_at = wep_panel_counter_offset(&wep, is_folder)?;

    let wl_path = format!("{dest_dir}/WindowList");
    let (mut wl_items, wl_tail) = match crate::swx::stream(cfb, &wl_path) {
        Some(raw) => parse_name_list(&raw)?,
        None => (Vec::new(), vec![0]),
    };

    let new_storage = reserve_panel_storage(cfb, &dest_dir, &wl_items, &mut wep, counter_at)?;
    let new_panel_dir = format!("{dest_dir}/{new_storage}");

    let new_panel_id = all
        .iter()
        .filter(|s| s.group == MASTER)
        .map(|s| s.id)
        .max()
        .unwrap_or(1_000_000)
        + 1;

    let mut ns = load_ns(cfb)?;
    let new_name_id = ns.add_entry(dest_ns_group, name)?;

    if !wo.has_document_counters() {
        return Err("unknown master panel WindowObject counter layout".into());
    }
    wo.reset_for_empty_panel(new_name_id, name, new_panel_id, 0x0080_8080);
    let wo_bytes = wo.encode();
    let wo_rt = WindowObjectProps::parse(&wo_bytes)
        .ok_or("internal error: generated master panel WindowObject failed round-trip")?;
    if wo_rt != wo {
        return Err("internal error: generated master panel WindowObject round-trip mismatch".into());
    }

    let empty_go = PanelObjects { version: 2, objects: Vec::new(), footer: vec![0, 0, 0, 0, 0] }.stream();
    PanelObjects::parse(&empty_go)
        .map_err(|e| format!("internal error: generated empty GraphicalObject failed round-trip: {e}"))?;
    let empty_sf: [u8; 13] = [6, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0];

    let updated_mpm = if let Ok((mpm_path, mut mpm)) = MasterPanelManager::load(cfb, target_index) {
        mpm.add_master_panel(new_panel_id);
        let bytes = mpm.encode();
        let rt = MasterPanelManager::parse(&bytes)
            .map_err(|e| format!("internal error: updated MasterPanelManagerStream failed round-trip: {e}"))?;
        if rt != mpm {
            return Err("internal error: updated MasterPanelManagerStream round-trip mismatch".into());
        }
        Some((mpm_path, bytes))
    } else {
        None
    };

    cfb.create_storage(&new_panel_dir)
        .map_err(|e| format!("failed to create {new_panel_dir}: {e}"))?;
    crate::swx::write_stream(cfb, &format!("{new_panel_dir}/Version"), &template_ver).map_err(|e| e.to_string())?;
    crate::swx::write_stream(cfb, &format!("{new_panel_dir}/TabGroup"), &template_tab).map_err(|e| e.to_string())?;
    crate::swx::write_stream(cfb, &format!("{new_panel_dir}/StatusFlags"), &empty_sf).map_err(|e| e.to_string())?;
    crate::swx::write_stream(cfb, &format!("{new_panel_dir}/GraphicalObject"), &empty_go).map_err(|e| e.to_string())?;
    crate::swx::write_stream(cfb, &format!("{new_panel_dir}/ParisonGraphCount"), &[0u8; 5]).map_err(|e| e.to_string())?;
    crate::swx::write_stream(cfb, &format!("{new_panel_dir}/PropertyAlias"), &[0u8; 5]).map_err(|e| e.to_string())?;
    crate::swx::write_stream(cfb, &format!("{new_panel_dir}/WindowObject"), &wo_bytes).map_err(|e| e.to_string())?;

    wl_items.push(new_storage);
    crate::swx::write_stream(cfb, &wl_path, &encode_name_list(&wl_items, &wl_tail)).map_err(|e| e.to_string())?;
    crate::swx::write_stream(cfb, &wep_path, &wep).map_err(|e| e.to_string())?;
    if let Some((mpm_path, mpm_bytes)) = updated_mpm {
        crate::swx::write_stream(cfb, &mpm_path, &mpm_bytes).map_err(|e| e.to_string())?;
    }
    save_ns(cfb, &ns)?;

    let mut path_parts = resolved_folders;
    path_parts.push(name.to_owned());
    Ok(CreatedScreen {
        group: MASTER.to_owned(),
        path: path_parts.join("\\"),
        name: name.to_owned(),
        id: new_panel_id,
        storage_dir: new_panel_dir,
    })
}

/// Moves a panel storage (`PanelK`) between root and subfolders of `Base Panels`, `Master Panels`,
/// or within its enclosing `Popup Window`. Updates source and destination `WindowList`, destination
/// `WindowEditorProperties`, copies and removes the CFB storage cleanly, and relocates the panel's
/// entry in `/Services/NameServer` without changing `PanelID` or `NameServer` ID.
pub fn move_panel(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    panel_query: &str,
    dest_folder: Option<&str>,
) -> Result<MovedScreen, String> {
    let all = list_screens(cfb, target_index, false);
    let src = resolve_panel_query(cfb, target_index, &all, group, panel_query)?;
    let (src_parent_dir, src_storage_name) = src.dir.rsplit_once('/').ok_or("invalid panel storage path")?;
    let comp = target_component_dir(cfb, target_index)?;

    let root_dir = match src.group {
        BASE => format!("{comp}/WindowList/BasePanelsList"),
        MASTER => format!("{comp}/WindowList/MasterPanelsNodeStorage"),
        POPUP => popup_window_storage_dir(&src.dir).ok_or("invalid popup window storage path")?,
        _ => unreachable!(),
    };

    let (dest_dir, dest_is_folder, resolved_folders) = match dest_folder.map(str::trim).filter(|s| !s.is_empty()) {
        Some(f) => resolve_or_create_folder_under(cfb, &root_dir, f, true)?,
        None => (root_dir, false, Vec::new()),
    };

    if src_parent_dir == dest_dir {
        return Err(format!("panel «{}» is already in the destination folder", src.path()));
    }

    // Read all source metadata and streams BEFORE mutating the CFB.
    let src_wo = crate::swx::stream(cfb, &format!("{}/WindowObject", src.dir))
        .ok_or("source panel is missing WindowObject")?;
    let (name_id, _, panel_id, _) = parse_window_object(&src_wo).ok_or("unrecognized WindowObject on source panel")?;
    let src_streams = crate::vdz::streams_under(cfb, &src.dir);
    if src_streams.is_empty() {
        return Err(format!("source panel storage {} has no streams", src.dir));
    }

    let dest_wep_path = format!("{dest_dir}/WindowEditorProperties");
    let mut dest_wep = crate::swx::stream(cfb, &dest_wep_path).ok_or_else(|| format!("missing {dest_wep_path}"))?;
    let dest_ns_group = u32_at(&dest_wep, 0).ok_or("destination WindowEditorProperties missing NameServer group")?;
    let counter_at = wep_panel_counter_offset(&dest_wep, dest_is_folder)?;

    let dest_wl_path = format!("{dest_dir}/WindowList");
    let (mut dest_wl_items, dest_wl_tail) = match crate::swx::stream(cfb, &dest_wl_path) {
        Some(raw) => parse_name_list(&raw)?,
        None => (Vec::new(), vec![0]),
    };

    let src_wl_path = format!("{src_parent_dir}/WindowList");
    let src_wl_raw = crate::swx::stream(cfb, &src_wl_path).ok_or("missing source parent WindowList")?;
    let (mut src_wl_items, src_wl_tail) = parse_name_list(&src_wl_raw)?;
    if !src_wl_items.iter().any(|x| x == src_storage_name) {
        return Err(format!("source WindowList does not contain {src_storage_name}"));
    }

    let mut ns = load_ns(cfb)?;
    ns.move_entry(name_id, dest_ns_group)?;

    let new_storage = reserve_panel_storage(cfb, &dest_dir, &dest_wl_items, &mut dest_wep, counter_at)?;
    let dest_panel_dir = format!("{dest_dir}/{new_storage}");

    // Copy all source panel streams (including nested sub-storages) verbatim.
    let src_prefix = format!("{}/", src.dir);
    cfb.create_storage(&dest_panel_dir)
        .map_err(|e| format!("failed to create {dest_panel_dir}: {e}"))?;
    for (p, data) in &src_streams {
        let Some(rel) = p.strip_prefix(&src_prefix) else { continue };
        let target_p = format!("{dest_panel_dir}/{rel}");
        if let Some((parent, _)) = target_p.rsplit_once('/') {
            if parent != dest_panel_dir && !cfb.exists(parent) {
                cfb.create_storage_all(parent)
                    .map_err(|e| format!("failed to create {parent}: {e}"))?;
            }
        }
        crate::swx::write_stream(cfb, &target_p, data).map_err(|e| e.to_string())?;
    }

    // Update destination WindowList + WindowEditorProperties, remove source WindowList entry + storage, save NameServer.
    dest_wl_items.push(new_storage);
    crate::swx::write_stream(cfb, &dest_wl_path, &encode_name_list(&dest_wl_items, &dest_wl_tail))
        .map_err(|e| e.to_string())?;
    crate::swx::write_stream(cfb, &dest_wep_path, &dest_wep).map_err(|e| e.to_string())?;

    src_wl_items.retain(|x| x != src_storage_name);
    crate::swx::write_stream(cfb, &src_wl_path, &encode_name_list(&src_wl_items, &src_wl_tail))
        .map_err(|e| e.to_string())?;
    cfb.remove_storage_all(&src.dir)
        .map_err(|e| format!("failed to remove {}: {e}", src.dir))?;
    save_ns(cfb, &ns)?;

    let mut moved_screen = src.clone();
    moved_screen.folders = resolved_folders;
    moved_screen.dir = dest_panel_dir.clone();
    Ok(MovedScreen {
        group: src.group.to_owned(),
        old_path: src.path(),
        path: moved_screen.path(),
        name: src.name,
        id: panel_id,
        old_storage_dir: src.dir,
        storage_dir: dest_panel_dir,
    })
}

/// Extracts `(ns_group, folder_name, name_id)` from `FolderN/WindowEditorProperties` (tolerable to corrupted names).
fn folder_wep_meta(b: &[u8]) -> Option<(u32, String, u32)> {
    let ns_group = u32_at(b, 0)?;
    let name_end = folder_name_end(b)?;
    let name = bstr_at(b, 58).map(|(name, _)| name).unwrap_or_default();
    let name_id = u32_at(b, name_end)?;
    Some((ns_group, name, name_id))
}

struct ResolvedFolder {
    group: &'static str,
    parent_dir: String,
    storage_name: String,
    dir: String,
    path: String,
    name: String,
}

fn resolve_existing_folder(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    folder_path: &str,
) -> Result<ResolvedFolder, String> {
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
            let pw_raw = crate::swx::stream(cfb, &format!("{popups_dir}/PopupWindows"))
                .ok_or("target has no popup windows")?;
            let (_, wins, _) = parse_popup_list(&pw_raw)?;
            let mut matched = None;
            for w in wins {
                let wdir = format!("{popups_dir}/{w}");
                if let Some(props) = crate::swx::stream(cfb, &format!("{wdir}/PageListProperties")) {
                    let (wname, wid) = match parse_page_list_props(&props) {
                        Some((_, wid, n, _, _)) => (n, wid),
                        None => (w.clone(), u32_at(&props, 8).unwrap_or_default()),
                    };
                    let wid_match = segs[0]
                        .strip_prefix(['W', 'w'])
                        .and_then(|s| s.parse::<u32>().ok())
                        .is_some_and(|id| id == wid);
                    if (!wname.is_empty() && wname.eq_ignore_ascii_case(segs[0])) || w.eq_ignore_ascii_case(segs[0]) || wid_match {
                        matched = Some((wdir, if wname.is_empty() { w.clone() } else { wname }));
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
    let mut storage_name = String::new();
    let mut final_name = String::new();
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
                hit = Some((fdir, fstorage.clone(), fname.unwrap_or_else(|| fstorage.clone())));
                break;
            }
        }
        let Some((fdir, fstorage, fname)) = hit else {
            return Err(format!("panel folder «{seg}» does not exist in «{folder_path}»"));
        };
        resolved_parts.push(fname.clone());
        if idx + 1 == folder_segs.len() {
            parent_dir = cur_dir.clone();
            storage_name = fstorage;
            final_name = fname;
        }
        cur_dir = fdir;
    }

    Ok(ResolvedFolder {
        group: g,
        parent_dir,
        storage_name,
        dir: cur_dir,
        path: resolved_parts.join("\\"),
        name: final_name,
    })
}

struct SubtreePanel {
    path: String,
    id: u32,
    name_id: Option<u32>,
}

struct SubtreeFolder {
    path: String,
    ns_group: Option<u32>,
    name_id: Option<u32>,
}

fn collect_folder_subtree(
    cfb: &mut Cfb,
    dir: &str,
    path_prefix: &str,
    panels: &mut Vec<SubtreePanel>,
    subfolders: &mut Vec<SubtreeFolder>,
) -> Result<(), String> {
    if let Some(wl_raw) = crate::swx::stream(cfb, &format!("{dir}/WindowList")) {
        let (items, _) = parse_name_list(&wl_raw)?;
        for storage in items {
            let pdir = format!("{dir}/{storage}");
            if let Some(wo) = crate::swx::stream(cfb, &format!("{pdir}/WindowObject")) {
                if let Some((nid, pname, pid, _)) = parse_window_object(&wo) {
                    panels.push(SubtreePanel {
                        path: format!("{path_prefix}\\{pname}"),
                        id: pid,
                        name_id: Some(nid),
                    });
                    continue;
                }
            }
            panels.push(SubtreePanel {
                path: format!("{path_prefix}\\{storage}"),
                id: 0,
                name_id: None,
            });
        }
    }
    if let Some(fl_raw) = crate::swx::stream(cfb, &format!("{dir}/FolderList")) {
        let (items, _) = parse_name_list(&fl_raw)?;
        for fstorage in items {
            let fdir = format!("{dir}/{fstorage}");
            let meta = crate::swx::stream(cfb, &format!("{fdir}/WindowEditorProperties"))
                .and_then(|wep| folder_wep_meta(&wep));
            let (ns_group, fname, name_id) = match meta {
                Some((g, n, nid)) => (Some(g), if n.is_empty() { fstorage.clone() } else { n }, Some(nid)),
                None => (None, fstorage.clone(), None),
            };
            let subpath = format!("{path_prefix}\\{fname}");
            subfolders.push(SubtreeFolder { path: subpath.clone(), ns_group, name_id });
            collect_folder_subtree(cfb, &fdir, &subpath, panels, subfolders)?;
        }
    }
    Ok(())
}

/// Deletes a panel folder from `Base Panels`, `Master Panels`, or `Popup Windows` (for popups,
/// specify `Window\Folder`). Refuses non-empty folders unless `recursive = true`, refuses if
/// deleting all base panels in the target, and checks `panel_id_references` unless `force = true`.
/// Removes the folder from its parent `FolderList`, deletes its CFB storage, and cleans `/Services/NameServer`
/// (and `MasterPanelManagerStream` for recursively deleted base/master panels).
pub fn delete_panel_folder(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    folder_path: &str,
    recursive: bool,
    force: bool,
) -> Result<DeletedFolder, String> {
    let target = resolve_existing_folder(cfb, target_index, group, folder_path)?;

    let mut panels = Vec::new();
    let mut subfolders = Vec::new();
    collect_folder_subtree(cfb, &target.dir, &target.path, &mut panels, &mut subfolders)?;

    if (!panels.is_empty() || !subfolders.is_empty()) && !recursive {
        return Err(format!(
            "panel folder «{}» is not empty ({} panel(s), {} subfolder(s)); pass recursive=true to delete it and its contents",
            target.path,
            panels.len(),
            subfolders.len()
        ));
    }

    if target.group == BASE && !panels.is_empty() {
        let total_base = list_screens(cfb, target_index, false)
            .into_iter()
            .filter(|s| s.group == BASE)
            .count();
        if panels.len() >= total_base {
            return Err(format!(
                "cannot delete folder «{}»: it contains all remaining base panels in the target",
                target.path
            ));
        }
    }

    let check_ids: Vec<u32> = panels.iter().filter(|p| p.id != 0).map(|p| p.id).collect();
    let refs = panel_id_references(cfb, target_index, &check_ids);
    if !refs.is_empty() && !force {
        return Err(format!(
            "folder «{}» contains panel(s) referenced in {} location(s): {} (pass force=true to delete anyway)",
            target.path,
            refs.len(),
            refs.join("; ")
        ));
    }

    let parent_fl_path = format!("{}/FolderList", target.parent_dir);
    let parent_fl_raw = crate::swx::stream(cfb, &parent_fl_path).ok_or("missing parent FolderList")?;
    let (mut parent_folders, parent_fl_tail) = parse_name_list(&parent_fl_raw)?;

    let target_meta = crate::swx::stream(cfb, &format!("{}/WindowEditorProperties", target.dir))
        .and_then(|wep| folder_wep_meta(&wep));

    let mut ns = load_ns(cfb)?;
    for p in &panels {
        if let Some(nid) = p.name_id {
            ns.remove_entry(nid);
        }
    }
    for sf in &subfolders {
        if let Some(nid) = sf.name_id {
            ns.remove_entry(nid);
        }
        if let Some(grp) = sf.ns_group {
            ns.remove_group(grp);
        }
    }
    if let Some((grp, _, nid)) = target_meta {
        ns.remove_entry(nid);
        ns.remove_group(grp);
    }

    // Clean MasterPanelManagerStream if base/master panels were deleted recursively.
    let updated_mpm = if !check_ids.is_empty() && matches!(target.group, BASE | MASTER) {
        if let Ok((mpm_path, mut mpm)) = MasterPanelManager::load(cfb, target_index) {
            let mut mutated = false;
            for &pid in &check_ids {
                let changed = match target.group {
                    BASE => mpm.remove_base_panel(pid),
                    MASTER => mpm.remove_master_panel(pid),
                    _ => false,
                };
                mutated |= changed;
            }
            if mutated {
                Some((mpm_path, mpm.encode()))
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    parent_folders.retain(|x| x != &target.storage_name);
    crate::swx::write_stream(cfb, &parent_fl_path, &encode_name_list(&parent_folders, &parent_fl_tail))
        .map_err(|e| e.to_string())?;
    cfb.remove_storage_all(&target.dir)
        .map_err(|e| format!("failed to remove {}: {e}", target.dir))?;
    if let Some((mpm_path, mpm_bytes)) = updated_mpm {
        crate::swx::write_stream(cfb, &mpm_path, &mpm_bytes).map_err(|e| e.to_string())?;
    }
    save_ns(cfb, &ns)?;

    Ok(DeletedFolder {
        group: target.group.to_owned(),
        path: target.path,
        name: target.name,
        storage_dir: target.dir,
        deleted_panels: panels.into_iter().map(|p| p.path).collect(),
        deleted_subfolders: subfolders.into_iter().map(|f| f.path).collect(),
        dangling_references: refs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integrity_refuses_exhausted_counters() {
        let mut ns = NsTree { roots: Vec::new(), counter: u32::MAX };
        assert!(ns.alloc_id().is_err());
        let cfb = crate::swx::open_vdz(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        let mut root = build_popup_wep(10, 9, u32::MAX);
        assert!(reserve_panel_storage(&cfb, "/", &[], &mut root, 66).is_err());
        assert_eq!(u32_at(&root, 66), Some(u32::MAX));
    }

    #[test]
    fn integrity_refuses_ambiguous_window_counter() {
        let mut folder = build_folder_wep(10, 9, "Modo", 11);
        assert_eq!(wep_panel_counter_offset(&folder, true), Ok(folder.len() - 13));
        put_u32(&mut folder, 58, 0);
        assert!(wep_panel_counter_offset(&folder, false).is_err());
        assert!(rewrite_folder_wep(&folder, "Fixed").is_err());
        assert!(folder_wep_meta(&folder).is_none());
        let mut root = build_popup_wep(10, 9, 5);
        assert_eq!(wep_panel_counter_offset(&root, false), Ok(66));
        root.truncate(70);
        assert!(wep_panel_counter_offset(&root, false).is_err());
    }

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

        // 1. Base panel clone (Start -> Start_LAB5) gets completely disjoint string_ids.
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

        let cloned_base = clone_panel(&mut cfb, 0, "Start", "Start_LAB5", None, false).unwrap();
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
        let cloned_before_edit = read_panel_objects(&mut cfb, 0, Some("base"), "Start_LAB5").unwrap();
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
            .expect("expected a Text object with non-empty text in Start_LAB5");
        let ops: Vec<vijeo_core::PanelEditOp> = serde_json::from_value(serde_json::json!([
            { "op": "set_text", "object": target_obj_path, "old": sample_text, "new": "LAB5_REPLACED_LABEL" }
        ]))
        .unwrap();
        let edit_res = crate::panel_ops::edit_panel_offline(&mut cfb, 0, Some("base"), "Start_LAB5", &ops, false).unwrap();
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
            !orig_all_strings.iter().any(|s| s.contains("LAB5_REPLACED_LABEL")),
            "edit on clone leaked into original panel: {orig_all_strings:?}"
        );

        let cloned_read = read_panel_objects(&mut cfb, 0, Some("base"), "Start_LAB5").unwrap();
        let cloned_all_strings: Vec<String> = cloned_read
            .objects
            .iter()
            .flat_map(|o| o.strings.iter().chain(o.children.iter().flat_map(|c| c.strings.iter())))
            .cloned()
            .collect();
        assert!(cloned_all_strings.iter().any(|s| s.contains("LAB5_REPLACED_LABEL")));

        // 3. Master panel and Popup panel clones also get completely disjoint string_ids.
        let src_master = find_screen(&list_screens(&mut cfb, 0, false), Some("master"), "Standard").unwrap().clone();
        let src_master_ids = ids_of(&mut cfb, &src_master.dir);
        let cloned_master = clone_master_panel(&mut cfb, 0, "Standard", "Standard_LAB5", None).unwrap();
        let cloned_master_ids = ids_of(&mut cfb, &cloned_master.storage_dir);
        assert_eq!(cloned_master_ids.len(), src_master_ids.len());
        assert!(cloned_master_ids.iter().all(|id| !src_master_ids.contains(id)));

        let src_pop = list_screens(&mut cfb, 0, false).into_iter().find(|s| s.group == POPUP).unwrap();
        let (win_name, _) = src_pop.window.clone().unwrap();
        let src_pop_ids = ids_of(&mut cfb, &src_pop.dir);
        let cloned_pop = clone_popup_panel(&mut cfb, 0, &win_name, &src_pop.name, "Pop_LAB5", None).unwrap();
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
        clone_panel_into_dir(&mut cfb, 0, &src_pop.dir, &folder_dir, true, "Modo_LAB3", 10_500, false).unwrap();
        let cloned = clone_popup_panel(&mut cfb, 0, &win_name, "Modo_LAB3", "Modo_LAB5", Some(10_501)).unwrap();
        assert_eq!(cloned.name, "Modo_LAB5");
        assert_eq!(cloned.path, format!("Modo\\{win_name}\\Modo_LAB5"));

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
        assert_eq!(modo_panels.len(), 2, "expected Modo_LAB3 and Modo_LAB5 inside folder Modo: {modo_panels:#?}");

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
            .any(|s| s.group == POPUP && s.folders == vec!["ModoReparado".to_owned()] && s.name == "Modo_LAB5"));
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

    #[test]
    fn page_list_props_decodes_flags_4_with_4char_and_15char_names_and_preserves_trailing_byte() {
        // Construct PageListProperties with +46 == 4 and 4-char ("Modo", len=10=0x0A -> '\n' under old bug!)
        // and 15-char ("PopupWindowName", len=32=0x20 -> ' ' under old bug!), plus non-zero trailing byte 0x64.
        for (name, trailing) in [("Modo", 0x64u8), ("PopupWindowName", 0x2eu8), ("A", 0x53u8)] {
            let mut raw = build_page_list_props(4980, 3, name, 486, 455);
            // Default build_page_list_props must write 0u32 at +46.
            assert_eq!(u32_at(&raw, 46), Some(0));
            // Simulate Vijeo setting +46 = 4 and a distinct trailing byte.
            put_u32(&mut raw, 46, 4);
            *raw.last_mut().unwrap() = trailing;

            let (nid, wid, decoded, len_at, end) = parse_page_list_props(&raw).expect("parse_page_list_props");
            assert_eq!((nid, wid, decoded.as_str(), len_at), (4980, 3, name, 54));
            assert_eq!(&raw[end..], &[trailing]);

            // Rewriting must update len1 & len2 and preserve the exact trailing byte.
            let rewritten = rewrite_page_list_props(&raw, 4980, 3, "RenamedWin").unwrap();
            let (nid2, wid2, decoded2, _, end2) = parse_page_list_props(&rewritten).unwrap();
            assert_eq!((nid2, wid2, decoded2.as_str()), (4980, 3, "RenamedWin"));
            assert_eq!(u32_at(&rewritten, 50), u32_at(&rewritten, 54));
            assert_eq!(&rewritten[end2..], &[trailing]);
        }

        // Verify collect_screens decodes "Modo" (not "\n") when +46 == 4 in a stream map.
        let mut raw_modo = build_page_list_props(4980, 3, "Modo", 486, 455);
        put_u32(&mut raw_modo, 46, 4);
        *raw_modo.last_mut().unwrap() = 0x64;
        let pw_list = encode_popup_list(1, &["UniqueName7".to_owned()], &[0; 5]);
        let wl = encode_name_list(&["Panel0".to_owned()], &[0]);
        let mut wo = Vec::new();
        wo.extend_from_slice(&0x0Bu32.to_le_bytes());
        wo.extend_from_slice(&5000u32.to_le_bytes());
        wo.extend_from_slice(&bstr_bytes("MODO_AUTO_LAB1"));
        wo.extend_from_slice(&11301u32.to_le_bytes());
        let mut map: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        map.insert("/Targets/Target 1/Component 1/WindowList/BasePanelsList/WindowList".into(), encode_name_list(&[], &[0]));
        map.insert("/Targets/Target 1/Component 1/PopupWindowList/PopupWindows".into(), pw_list);
        map.insert("/Targets/Target 1/Component 1/PopupWindowList/UniqueName7/PageListProperties".into(), raw_modo);
        map.insert("/Targets/Target 1/Component 1/PopupWindowList/UniqueName7/WindowList".into(), wl);
        map.insert("/Targets/Target 1/Component 1/PopupWindowList/UniqueName7/Panel0/WindowObject".into(), wo);
        let got = screens(&map);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].window, Some(("Modo".to_owned(), 3)));
        assert_eq!(got[0].path(), "Modo\\MODO_AUTO_LAB1");
    }

    #[test]
    fn renames_multi_panel_subfolder_0panel_and_empty_corrupt_popup_windows() {
        let p = std::path::Path::new(CORPUS).join("../McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();
        let before_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();

        // Capture original trailing byte of ComErrorCodes (UniqueName0, W1).
        let orig_wins = list_popup_windows(&mut cfb, 0).unwrap();
        assert_eq!(orig_wins.len(), 1);
        let orig_win = orig_wins[0].clone();
        let orig_props_path = format!("{}/PageListProperties", orig_win.dir);
        let orig_raw = crate::swx::stream(&mut cfb, &orig_props_path).unwrap();
        let orig_trailing = *orig_raw.last().unwrap();

        // 1. Add a second panel AND a panel inside a subfolder under the existing popup window (multi-panel + subfolder).
        let orig_pop = list_screens(&mut cfb, 0, false).into_iter().find(|s| s.group == POPUP).unwrap();
        clone_popup_panel(&mut cfb, 0, &orig_win.name, &orig_pop.name, "Panel2", None).unwrap();

        let win_wep = crate::swx::stream(&mut cfb, &format!("{}/WindowEditorProperties", orig_win.dir)).unwrap();
        let parent_ns_group = u32_at(&win_wep, 0).unwrap();
        let mut ns = load_ns(&mut cfb).unwrap();
        let (child_group, folder_name_id) = ns.add_child_group(parent_ns_group, "SubA").unwrap();
        let folder_dir = format!("{}/Folder0", orig_win.dir);
        cfb.create_storage(&folder_dir).unwrap();
        crate::swx::write_stream(&mut cfb, &format!("{folder_dir}/Version"), &12u32.to_le_bytes()).unwrap();
        crate::swx::write_stream(&mut cfb, &format!("{folder_dir}/WindowList"), &encode_name_list(&[], &[0])).unwrap();
        crate::swx::write_stream(&mut cfb, &format!("{folder_dir}/FolderList"), &encode_name_list(&[], &[0])).unwrap();
        crate::swx::write_stream(
            &mut cfb,
            &format!("{folder_dir}/WindowEditorProperties"),
            &build_folder_wep(child_group, parent_ns_group, "SubA", folder_name_id),
        )
        .unwrap();
        crate::swx::write_stream(&mut cfb, &format!("{}/FolderList", orig_win.dir), &encode_name_list(&["Folder0".into()], &[0])).unwrap();
        save_ns(&mut cfb, &ns).unwrap();
        clone_panel_into_dir(&mut cfb, 0, &orig_pop.dir, &folder_dir, true, "PanelSub", 10_550, false).unwrap();

        // Rename the multi-panel + subfolder popup window by name via rename_panel (must NOT fail with "has multiple panels"!).
        let ren1 = rename_panel(&mut cfb, 0, Some("popup"), &orig_win.name, "Modo").unwrap();
        assert_eq!((ren1.group.as_str(), ren1.name.as_str(), ren1.id), (POPUP, "Modo", orig_win.window_id));
        let after_raw = crate::swx::stream(&mut cfb, &orig_props_path).unwrap();
        assert_eq!(*after_raw.last().unwrap(), orig_trailing, "trailing byte must be preserved");
        assert_eq!(load_ns(&mut cfb).unwrap().entry_name(orig_win.name_id), Some("Modo"));
        assert!(list_screens(&mut cfb, 0, false)
            .iter()
            .filter(|s| s.group == POPUP)
            .all(|s| s.window == Some(("Modo".to_owned(), orig_win.window_id))));

        // Rename an inner popup panel via `Window\Panel` without changing the popup window name.
        let ren_inner = rename_panel_with_kind(&mut cfb, 0, Some("popup"), true, "Modo\\Panel2", "Panel2Renamed").unwrap();
        assert_eq!(ren_inner.name, "Panel2Renamed");
        assert_eq!(list_popup_windows(&mut cfb, 0).unwrap()[0].name, "Modo");

        // 2. Reject invalid, reserved, whitespace, and duplicate names.
        for bad in ["", " ", " Modo", "Modo ", "Bad Name", "_Motor", "1Modo", "Bad-Name", "while", "HMI", "int", "Sys"] {
            assert!(rename_popup_window(&mut cfb, 0, "Modo", bad).is_err(), "expected error for bad name {bad:?}");
        }
        // Reject exact no-op when already healthy.
        assert!(rename_popup_window(&mut cfb, 0, "Modo", "Modo").is_err());

        // Create a second popup window and verify duplicate name rejection.
        create_popup_window(&mut cfb, 0, "SecondWin").unwrap();
        assert!(rename_popup_window(&mut cfb, 0, "Modo", "secondwin").is_err());

        // 3. Test 0-panel popup window rename (remove inner panel from SecondWin).
        let sec_win = list_popup_windows(&mut cfb, 0).unwrap().into_iter().find(|w| w.name == "SecondWin").unwrap();
        delete_panel(&mut cfb, 0, Some("popup"), "SecondWin\\Panel1", true).unwrap();
        assert!(list_screens(&mut cfb, 0, false).iter().all(|s| s.window.as_ref().map(|(n, _)| n.as_str()) != Some("SecondWin")));
        let ren_zero = rename_popup_window(&mut cfb, 0, "SecondWin", "ZeroPanelWin").unwrap();
        assert_eq!((ren_zero.name.as_str(), ren_zero.id), ("ZeroPanelWin", sec_win.window_id));

        // 4. Test empty-named (len=2 `[0,0]`) repair via `""`, then `len=0` repair via `W<id>`,
        //    then corrupt BSTR + mismatched len1 repair via `UniqueNameK`.
        // 4a. Empty BSTR (len=2, [0,0]) -> rename via `""`.
        let mut empty_bstr = crate::swx::stream(&mut cfb, &orig_props_path).unwrap();
        let (_, _, _, _, end_e) = parse_page_list_props(&empty_bstr).unwrap();
        let tail_e = empty_bstr[end_e..].to_vec();
        empty_bstr.truncate(50);
        empty_bstr.extend_from_slice(&2u32.to_le_bytes()); // len1 = 2
        empty_bstr.extend_from_slice(&2u32.to_le_bytes()); // len2 = 2
        empty_bstr.extend_from_slice(&[0, 0]);
        empty_bstr.extend_from_slice(&tail_e);
        crate::swx::write_stream(&mut cfb, &orig_props_path, &empty_bstr).unwrap();
        assert_eq!(list_popup_windows(&mut cfb, 0).unwrap()[0].name, "");
        let rep1 = rename_popup_window(&mut cfb, 0, "", "RepairedEmpty").unwrap();
        assert_eq!((rep1.old_path.as_str(), rep1.name.as_str(), rep1.id), (orig_win.storage.as_str(), "RepairedEmpty", orig_win.window_id));
        assert_eq!(*crate::swx::stream(&mut cfb, &orig_props_path).unwrap().last().unwrap(), orig_trailing);

        // 4b. len == 0 at +54 -> rename via `W<id>`.
        let mut zero_len = crate::swx::stream(&mut cfb, &orig_props_path).unwrap();
        let (_, _, _, _, end_z) = parse_page_list_props(&zero_len).unwrap();
        let tail_z = zero_len[end_z..].to_vec();
        zero_len.truncate(50);
        zero_len.extend_from_slice(&0u32.to_le_bytes()); // len1 = 0
        zero_len.extend_from_slice(&0u32.to_le_bytes()); // len2 = 0
        zero_len.extend_from_slice(&tail_z);
        crate::swx::write_stream(&mut cfb, &orig_props_path, &zero_len).unwrap();
        let rep2 = rename_popup_window(&mut cfb, 0, &format!("W{}", orig_win.window_id), "RepairedZeroLen").unwrap();
        assert_eq!(rep2.name, "RepairedZeroLen");
        assert_eq!(*crate::swx::stream(&mut cfb, &orig_props_path).unwrap().last().unwrap(), orig_trailing);

        // 4c. Corrupt BSTR payload (missing NUL) + mismatched len1 -> rename via `UniqueNameK`.
        let mut corrupt = crate::swx::stream(&mut cfb, &orig_props_path).unwrap();
        put_u32(&mut corrupt, 50, 999); // mismatched len1
        let (_, _, _, _, end_c) = parse_page_list_props(&corrupt).unwrap();
        corrupt[end_c - 2] = 0x41; // overwrite NUL terminator
        corrupt[end_c - 1] = 0x00;
        crate::swx::write_stream(&mut cfb, &orig_props_path, &corrupt).unwrap();
        let rep3 = rename_popup_window(&mut cfb, 0, &orig_win.storage, "ModoFinal").unwrap();
        assert_eq!(rep3.name, "ModoFinal");
        let fixed_raw = crate::swx::stream(&mut cfb, &orig_props_path).unwrap();
        assert_eq!(u32_at(&fixed_raw, 50), u32_at(&fixed_raw, 54), "len1 mismatch must be repaired");
        assert_eq!(*fixed_raw.last().unwrap(), orig_trailing);

        // 4d. Mismatched len1 with same name must be allowed to repair.
        let mut mismatch = fixed_raw.clone();
        put_u32(&mut mismatch, 50, 0);
        crate::swx::write_stream(&mut cfb, &orig_props_path, &mismatch).unwrap();
        let rep4 = rename_popup_window(&mut cfb, 0, "ModoFinal", "ModoFinal").unwrap();
        assert_eq!(rep4.name, "ModoFinal");
        let repaired_same = crate::swx::stream(&mut cfb, &orig_props_path).unwrap();
        assert_eq!(u32_at(&repaired_same, 50), u32_at(&repaired_same, 54));

        // 5. Reopen CFB and verify 0 new validation errors.
        let bytes = crate::swx::into_bytes(cfb).unwrap();
        let mut reopened = cfb::CompoundFile::open(std::io::Cursor::new(bytes)).unwrap();
        let wins_after = list_popup_windows(&mut reopened, 0).unwrap();
        assert!(wins_after.iter().any(|w| w.name == "ModoFinal" && w.window_id == orig_win.window_id));
        assert!(wins_after.iter().any(|w| w.name == "ZeroPanelWin" && w.window_id == sec_win.window_id));
        let after_val = crate::vdz_validate::validate_cfb(&mut reopened, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
        assert_eq!(after_val.errors, before_val.errors, "new validation errors: {:?}", after_val.diagnostics);
    }

    #[test]
    fn sample_site_modo_popup_window_regression_read_only_in_memory() {
        let candidates = [
            std::path::Path::new(r"tests/fixtures/SAMPLE_LAB3_A.vdz"),
            std::path::Path::new(r"tests/fixtures/SAMPLE_LAB5_B.vdz"),
        ];
        let mut checked = 0usize;
        for path in candidates {
            if !path.is_file() {
                continue;
            }
            checked += 1;
            // open_vdz reads into an in-memory Cursor<Vec<u8>>; original .vdz on disk is never modified.
            let mut cfb = crate::swx::open_vdz(path).unwrap();
            let screens_before = list_screens(&mut cfb, 0, false);
            assert!(
                !screens_before.iter().any(|s| s.window.as_ref().is_some_and(|(w, _)| w == "\n")),
                "{}: regression: popup window decoded as '\\n'",
                path.display()
            );
            let wins = list_popup_windows(&mut cfb, 0).unwrap();
            let modo = wins.iter().find(|w| w.name == "Modo").expect("expected popup window Modo");
            assert_eq!(modo.window_id, 3);
            assert_eq!(modo.storage, "UniqueName7");
            let orig_raw = crate::swx::stream(&mut cfb, &format!("{}/PageListProperties", modo.dir)).unwrap();
            let orig_trailing = *orig_raw.last().unwrap();

            // Rename multi-panel popup window Modo in memory and verify round-trip + trailing byte + NameServer.
            let ren = rename_panel_with_kind(&mut cfb, 0, Some("popup"), true, "Modo", "ModoRenombrado").unwrap();
            assert_eq!((ren.old_path.as_str(), ren.name.as_str(), ren.id), ("Modo", "ModoRenombrado", 3));
            let after_raw = crate::swx::stream(&mut cfb, &format!("{}/PageListProperties", modo.dir)).unwrap();
            assert_eq!(*after_raw.last().unwrap(), orig_trailing);
            assert_eq!(load_ns(&mut cfb).unwrap().entry_name(modo.name_id), Some("ModoRenombrado"));

            let bytes = crate::swx::into_bytes(cfb).unwrap();
            let mut reopened = cfb::CompoundFile::open(std::io::Cursor::new(bytes)).unwrap();
            let screens_after = list_screens(&mut reopened, 0, false);
            assert!(screens_after.iter().filter(|s| s.window == Some(("ModoRenombrado".to_owned(), 3))).count() > 1);
        }
        let _ = checked;
    }

    #[test]
    fn edits_popup_window_geometry_and_style_offline_and_renders_at_real_size() {
        let p = std::path::Path::new(
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz",
        );
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let wins = list_popup_windows(&mut cfb, 0).unwrap();
        let w = wins.iter().find(|w| w.name == "ComErrorCodes").expect("ComErrorCodes popup");
        assert_eq!((w.width, w.height, w.mode, w.window_style, w.lock_out_base_panel), (120, 60, 1, 0, false));

        // Exact byte-for-byte roundtrip of original PageListProperties before any edits.
        let orig_bytes = crate::swx::stream(&mut cfb, &format!("{}/PageListProperties", w.dir)).unwrap();
        let parsed = PageListProps::parse(&orig_bytes).unwrap();
        assert_eq!(parsed.encode(), orig_bytes);

        // Render before edit -> automatically uses popup window size 120x60.
        let r_before = crate::render::render_panel_svg(
            &mut cfb,
            0,
            Some("popup"),
            "ComErrorCodes",
            None,
            &crate::render::RenderOptions::default(),
        )
        .unwrap();
        assert_eq!((r_before.width, r_before.height), (120, 60));

        // Edit geometry, style, lock_out_base_panel, and non-empty description.
        let changes = PopupWindowEditChanges {
            width: Some(160),
            height: Some(64),
            top: Some(20),
            left: Some(30),
            mode: Some(0),
            always_on_top: Some(true),
            window_style: Some(2),
            lock_out_base_panel: Some(true),
            description: Some("Error details popup".into()),
        };
        let oversized = PopupWindowEditChanges { width: Some(260), ..Default::default() };
        assert!(edit_popup_window(&mut cfb, 0, "ComErrorCodes", &oversized, false).is_err());
        assert_eq!(crate::swx::stream(&mut cfb, &format!("{}/PageListProperties", w.dir)).unwrap(), orig_bytes);
        let edited = edit_popup_window(&mut cfb, 0, "ComErrorCodes", &changes, false).unwrap();
        assert!(edited.applied);
        assert_eq!(
            (
                edited.window.width,
                edited.window.height,
                edited.window.top,
                edited.window.left,
                edited.window.mode,
                edited.window.always_on_top,
                edited.window.window_style,
                edited.window.lock_out_base_panel,
                edited.window.description.as_str(),
            ),
            (160, 64, 20, 30, 0, true, 2, true, "Error details popup")
        );

        // Reopen CFB and verify screens + render reflect 160x64.
        let bytes = crate::swx::into_bytes(cfb).unwrap();
        let mut reopened = cfb::CompoundFile::open(std::io::Cursor::new(bytes)).unwrap();
        let screens_after = list_screens(&mut reopened, 0, false);
        let pop = screens_after.iter().find(|s| s.group == POPUP).unwrap();
        assert_eq!((pop.window_width, pop.window_height), (Some(160), Some(64)));
        let r_after = crate::render::render_panel_svg(
            &mut reopened,
            0,
            Some("popup"),
            "ComErrorCodes",
            None,
            &crate::render::RenderOptions::default(),
        )
        .unwrap();
        assert_eq!((r_after.width, r_after.height), (160, 64));
    }

    #[test]
    fn window_object_props_roundtrips_byte_for_byte_across_corpus() {
        let candidates = [
            std::path::PathBuf::from(CORPUS).join("../McpAlarmas.vdz"),
            std::path::PathBuf::from(CORPUS).join("../McpCarpetas.vdz"),
            std::path::PathBuf::from(CORPUS).join("../McpDosTargets.vdz"),
            std::path::PathBuf::from(r"tests/fixtures/SAMPLE_LAB1_A.vdz"),
            std::path::PathBuf::from(EXAMPLES).join("Compact_Modbus SL_M221_Book.vdz"),
            std::path::PathBuf::from(EXAMPLES).join("Compact_Hardwired_M221.vdz"),
        ];
        let mut parsed_count = 0usize;
        for path in &candidates {
            if !path.is_file() {
                continue;
            }
            let streams = streams_of(path);
            for (k, raw) in &streams {
                if !k.ends_with("/WindowObject") {
                    continue;
                }
                let props = WindowObjectProps::parse(raw)
                    .unwrap_or_else(|| panic!("failed to parse WindowObject {k} in {}", path.display()));
                assert_eq!(
                    props.encode(),
                    *raw,
                    "WindowObject round-trip mismatch on {k} in {}",
                    path.display()
                );
                parsed_count += 1;
            }
        }
        if parsed_count > 0 {
            let sample_site = std::path::Path::new(r"tests/fixtures/SAMPLE_LAB1_A.vdz");
            if sample_site.is_file() {
                let mut cfb = crate::swx::open_vdz(sample_site).unwrap();
                let mp = read_panel_props(&mut cfb, 0, Some("master"), "Modelo_Registro_Acceso_LAB1").unwrap();
                assert_eq!(mp.group, MASTER);
                assert_eq!(mp.panel_id, 1_000_007);
                assert_eq!(mp.back_color_raw, 0x00FF_FF80);
                assert_eq!(mp.back_color, "80FFFF");
                assert_eq!(mp.description, "Pantalla inicial de presentación");
                assert_eq!(mp.publish_to, 1);
                assert!(!mp.publish_to_webgate);
            }
        }
    }

    #[test]
    fn reads_and_edits_panel_props_across_base_master_and_popup() {
        let p = std::path::Path::new(CORPUS).join("../McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();

        // 1. Read initial properties of Base (Start), Master (Standard), and Popup (ComErrorCodes\Panel1).
        let base_p = read_panel_props(&mut cfb, 0, Some("base"), "Start").unwrap();
        assert_eq!(base_p.panel_id, 1);
        assert_eq!(base_p.back_color, "DDDDDD");
        assert_eq!(base_p.back_color_raw, 0x00DD_DDDD);
        assert_eq!(base_p.publish_to, 1);
        assert!(!base_p.publish_to_webgate);
        assert!(base_p.master_panel_id.is_some());

        let master_p = read_panel_props(&mut cfb, 0, Some("master"), "Standard").unwrap();
        assert_eq!(master_p.group, MASTER);
        assert_eq!(master_p.back_color, "808080");

        let popup_p = read_panel_props(&mut cfb, 0, Some("popup"), "ComErrorCodes\\Panel1").unwrap();
        assert_eq!(popup_p.group, POPUP);
        assert_eq!(popup_p.panel_id, 10_001);

        // 2. Dry-run does not modify WindowObject bytes.
        let wo_before = crate::swx::stream(&mut cfb, &format!("{}/WindowObject", base_p.dir)).unwrap();
        let color_rgb = parse_rrggbb_to_colorref("#123456").unwrap();
        assert_eq!(color_rgb, 0x0056_3412);
        assert_eq!(colorref_to_rrggbb(color_rgb), "123456");
        let dry = edit_panel_props(
            &mut cfb,
            0,
            Some("base"),
            "Start",
            &PanelPropsEditChanges {
                back_color: Some(color_rgb),
                description: Some("Main overview".into()),
                security_group: Some("Operators".into()),
                publish_to_webgate: Some(true),
                publish_to: None,
                panel_id: None,
            },
            true,
        )
        .unwrap();
        assert!(!dry.applied);
        assert_eq!(dry.changes.len(), 4);
        assert_eq!(crate::swx::stream(&mut cfb, &format!("{}/WindowObject", base_p.dir)).unwrap(), wo_before);

        // 3. Apply edits to Base panel (including PanelID update synced with MasterPanelManagerStream).
        let unref_panel = read_panel_props(&mut cfb, 0, Some("base"), "Folder1\\Panel5").unwrap();
        let old_base_id = unref_panel.panel_id;
        let edited_base = edit_panel_props(
            &mut cfb,
            0,
            Some("base"),
            "Folder1\\Panel5",
            &PanelPropsEditChanges {
                back_color: Some(color_rgb),
                description: Some("Diagnostic screen".into()),
                security_group: Some("Maintenance".into()),
                publish_to_webgate: Some(true),
                publish_to: None,
                panel_id: Some(777),
            },
            false,
        )
        .unwrap();
        assert!(edited_base.applied);
        assert_eq!(edited_base.panel.back_color, "123456");
        assert_eq!(edited_base.panel.back_color_raw, 0x0056_3412);
        assert_eq!(edited_base.panel.description, "Diagnostic screen");
        assert_eq!(edited_base.panel.security_group, "Maintenance");
        assert_eq!(edited_base.panel.publish_to, 3);
        assert!(edited_base.panel.publish_to_webgate);
        assert_eq!(edited_base.panel.panel_id, 777);

        let (_, mpm) = MasterPanelManager::load(&mut cfb, 0).unwrap();
        assert!(mpm.nodes.iter().any(|n| matches!(n, MasterPanelNode::Base(777))));
        assert!(!mpm.nodes.iter().any(|n| matches!(n, MasterPanelNode::Base(id) if *id == old_base_id)));

        // Toggle WebGate back off -> returns to HMIRuntime (1).
        let off = edit_panel_props(
            &mut cfb,
            0,
            Some("base"),
            "Folder1\\Panel5",
            &PanelPropsEditChanges { publish_to_webgate: Some(false), ..Default::default() },
            false,
        )
        .unwrap();
        assert_eq!(off.panel.publish_to, 1);
        assert!(!off.panel.publish_to_webgate);

        // 4. Edit Master panel PanelID -> updates MasterPanelManagerStream nodes AND links!
        let old_master_id = master_p.panel_id;
        let linked_bases_before: Vec<u32> = mpm
            .links
            .iter()
            .filter(|l| l.master_id == old_master_id)
            .map(|l| l.base_id)
            .collect();
        assert!(!linked_bases_before.is_empty());
        let edited_master = edit_panel_props(
            &mut cfb,
            0,
            Some("master"),
            "Standard",
            &PanelPropsEditChanges {
                back_color: Some(parse_rrggbb_to_colorref("102030").unwrap()),
                description: Some("Shared master header".into()),
                panel_id: Some(1_000_099),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        assert!(edited_master.applied);
        assert_eq!(edited_master.panel.panel_id, 1_000_099);
        let (_, mpm_after) = MasterPanelManager::load(&mut cfb, 0).unwrap();
        assert!(mpm_after.nodes.iter().any(|n| matches!(n, MasterPanelNode::Master { id: 1_000_099, .. })));
        for bid in &linked_bases_before {
            assert_eq!(mpm_after.master_of(*bid), Some(1_000_099));
        }

        // 5. Validation errors: duplicate PanelID, out-of-range PanelID, conflicting publish flags.
        assert!(edit_panel_props(
            &mut cfb,
            0,
            Some("base"),
            "Start",
            &PanelPropsEditChanges { panel_id: Some(777), ..Default::default() },
            false,
        )
        .is_err());
        assert!(edit_panel_props(
            &mut cfb,
            0,
            Some("base"),
            "Start",
            &PanelPropsEditChanges { panel_id: Some(10_005), ..Default::default() },
            false,
        )
        .is_err());
        assert!(edit_panel_props(
            &mut cfb,
            0,
            Some("master"),
            "Standard",
            &PanelPropsEditChanges { panel_id: Some(50), ..Default::default() },
            false,
        )
        .is_err());
        assert!(edit_panel_props(
            &mut cfb,
            0,
            Some("base"),
            "Start",
            &PanelPropsEditChanges { publish_to: Some(1), publish_to_webgate: Some(true), ..Default::default() },
            false,
        )
        .is_err());

        // 6. Edit Popup panel properties and verify full CFB reopen round-trip.
        let edited_pop = edit_panel_props(
            &mut cfb,
            0,
            Some("popup"),
            "ComErrorCodes\\Panel1",
            &PanelPropsEditChanges {
                back_color: Some(parse_rrggbb_to_colorref("AABBCC").unwrap()),
                description: Some("Popup desc".into()),
                security_group: Some("Admin".into()),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        assert!(edited_pop.applied);

        let bytes = crate::swx::into_bytes(cfb).unwrap();
        let mut reopened = cfb::CompoundFile::open(std::io::Cursor::new(bytes)).unwrap();
        let rt_base = read_panel_props(&mut reopened, 0, Some("base"), "Folder1\\Panel5").unwrap();
        assert_eq!((rt_base.panel_id, rt_base.back_color.as_str(), rt_base.description.as_str(), rt_base.security_group.as_str()), (777, "123456", "Diagnostic screen", "Maintenance"));
        let rt_master = read_panel_props(&mut reopened, 0, Some("master"), "Standard").unwrap();
        assert_eq!((rt_master.panel_id, rt_master.back_color.as_str(), rt_master.description.as_str()), (1_000_099, "102030", "Shared master header"));
        let rt_pop = read_panel_props(&mut reopened, 0, Some("popup"), "ComErrorCodes\\Panel1").unwrap();
        assert_eq!((rt_pop.back_color.as_str(), rt_pop.description.as_str(), rt_pop.security_group.as_str()), ("AABBCC", "Popup desc", "Admin"));
    }

    #[test]
    fn creates_empty_master_panels_at_root_and_subfolder_across_corpus() {
        for fixture in [
            std::path::PathBuf::from(CORPUS).join("../McpAlarmas.vdz"),
            std::path::PathBuf::from(CORPUS).join("../McpCarpetas.vdz"),
            std::path::PathBuf::from(r"tests/fixtures/SAMPLE_LAB1_A.vdz"),
        ] {
            if !fixture.is_file() {
                continue;
            }
            let mut cfb = crate::swx::open_vdz(&fixture).unwrap();
            let before_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
            let before_masters = list_screens(&mut cfb, 0, false).into_iter().filter(|s| s.group == MASTER).count();

            // 1. Create empty master panel at root.
            let m_root = create_master_panel(&mut cfb, 0, "MasterHeader", None).unwrap();
            assert_eq!(m_root.group, MASTER);
            assert_eq!(m_root.path, "MasterHeader");
            assert!(m_root.id >= 1_000_001);

            // Reject case-insensitive duplicate.
            assert!(create_master_panel(&mut cfb, 0, "masterheader", None).is_err());

            // 2. Create empty master panel inside nested subfolder.
            let m_sub = create_master_panel(&mut cfb, 0, "MasterFooter", Some("Shared\\Nav")).unwrap();
            assert_eq!(m_sub.group, MASTER);
            assert_eq!(m_sub.path, "Shared\\Nav\\MasterFooter");
            assert_eq!(m_sub.id, m_root.id + 1);

            // Verify readable objects (0), clean properties, MasterPanelManager registration, and NameServer.
            let objs = read_panel_objects(&mut cfb, 0, Some("master"), "MasterHeader").unwrap();
            assert_eq!(objs.count, 0);
            let props = read_panel_props(&mut cfb, 0, Some("master"), "Shared\\Nav\\MasterFooter").unwrap();
            assert_eq!(props.back_color, "808080");
            assert!(props.description.is_empty());
            assert!(props.security_group.is_empty());
            assert_eq!(props.publish_to, 1);

            if let Ok((_, mpm)) = MasterPanelManager::load(&mut cfb, 0) {
                assert!(mpm.nodes.iter().any(|n| matches!(n, MasterPanelNode::Master { id, .. } if *id == m_root.id)));
                assert!(mpm.nodes.iter().any(|n| matches!(n, MasterPanelNode::Master { id, .. } if *id == m_sub.id)));
            }

            // Can insert an object into the newly created master panel offline.
            let items: Vec<vijeo_core::PanelInsertItem> = serde_json::from_value(serde_json::json!([
                { "create": { "type": "text", "text": "Header" }, "x": 10, "y": 5, "name": "TxtHeader" }
            ]))
            .unwrap();
            let ins = crate::panel_ops::insert_panel_offline(&mut cfb, 0, Some("master"), "MasterHeader", &items, None, false).unwrap();
            assert!(ins.applied);
            assert_eq!(ins.objects.len(), 1);

            // Full CFB reopen + validation passes with 0 new errors.
            let bytes = crate::swx::into_bytes(cfb).unwrap();
            let mut reopened = cfb::CompoundFile::open(std::io::Cursor::new(bytes)).unwrap();
            let after_masters = list_screens(&mut reopened, 0, false).into_iter().filter(|s| s.group == MASTER).count();
            assert_eq!(after_masters, before_masters + 2);
            let after_val = crate::vdz_validate::validate_cfb(&mut reopened, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
            assert_eq!(after_val.errors, before_val.errors, "{}: {:?}", fixture.display(), after_val.diagnostics);
        }
    }

    #[test]
    fn moves_panels_across_base_master_and_popup_preserving_ids_and_objects() {
        let p = std::path::Path::new(CORPUS).join("../McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();
        let before_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();

        // 1. Base panel: move Energy (root) -> Plant\Power -> root, preserving PanelID, name_id, and objects.
        let energy_before = read_panel_props(&mut cfb, 0, Some("base"), "Energy").unwrap();
        let energy_objs_before = read_panel_objects(&mut cfb, 0, Some("base"), "Energy").unwrap().count;
        let moved1 = move_panel(&mut cfb, 0, Some("base"), "Energy", Some("Plant\\Power")).unwrap();
        assert_eq!(moved1.old_path, "Energy");
        assert_eq!(moved1.path, "Plant\\Power\\Energy");
        assert_eq!(moved1.id, energy_before.panel_id);
        assert!(!cfb.exists(&moved1.old_storage_dir));
        assert!(cfb.exists(&moved1.storage_dir));

        let energy_mid = read_panel_props(&mut cfb, 0, Some("base"), "Plant\\Power\\Energy").unwrap();
        assert_eq!(energy_mid.panel_id, energy_before.panel_id);
        assert_eq!(energy_mid.name_id, energy_before.name_id);
        assert_eq!(read_panel_objects(&mut cfb, 0, Some("base"), "Plant\\Power\\Energy").unwrap().count, energy_objs_before);

        // Moving to the same folder is rejected.
        assert!(move_panel(&mut cfb, 0, Some("base"), "Plant\\Power\\Energy", Some("Plant\\Power")).is_err());

        // Move back to root.
        let moved_back = move_panel(&mut cfb, 0, Some("base"), "Plant\\Power\\Energy", None).unwrap();
        assert_eq!(moved_back.path, "Energy");
        assert_eq!(moved_back.id, energy_before.panel_id);

        // 2. Master panel: move Standard -> Templates -> root.
        let std_before = read_panel_props(&mut cfb, 0, Some("master"), "Standard").unwrap();
        let std_moved = move_panel(&mut cfb, 0, Some("master"), "Standard", Some("Templates")).unwrap();
        assert_eq!(std_moved.path, "Templates\\Standard");
        assert_eq!(std_moved.id, std_before.panel_id);
        let std_mid = read_panel_props(&mut cfb, 0, Some("master"), "Templates\\Standard").unwrap();
        assert_eq!(std_mid.name_id, std_before.name_id);

        // 3. Popup panel: move ComErrorCodes\Panel1 -> SubPop -> root.
        let pop_before = read_panel_props(&mut cfb, 0, Some("popup"), "ComErrorCodes\\Panel1").unwrap();
        let pop_moved = move_panel(&mut cfb, 0, Some("popup"), "ComErrorCodes\\Panel1", Some("SubPop")).unwrap();
        assert_eq!(pop_moved.path, "SubPop\\ComErrorCodes\\Panel1");
        assert_eq!(pop_moved.id, pop_before.panel_id);
        let pop_mid = read_panel_props(&mut cfb, 0, Some("popup"), "SubPop\\ComErrorCodes\\Panel1").unwrap();
        assert_eq!(pop_mid.name_id, pop_before.name_id);
        let pop_back = move_panel(&mut cfb, 0, Some("popup"), "SubPop\\ComErrorCodes\\Panel1", None).unwrap();
        assert_eq!(pop_back.path, "ComErrorCodes\\Panel1");

        // Reopen CFB and verify 0 new validation errors.
        let bytes = crate::swx::into_bytes(cfb).unwrap();
        let mut reopened = cfb::CompoundFile::open(std::io::Cursor::new(bytes)).unwrap();
        let after_val = crate::vdz_validate::validate_cfb(&mut reopened, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
        assert_eq!(after_val.errors, before_val.errors, "new validation errors: {:?}", after_val.diagnostics);
    }

    #[test]
    fn deletes_panel_folders_enforcing_empty_recursive_and_reference_guards() {
        let p = std::path::Path::new(CORPUS).join("../McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();
        let before_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();

        // 1. Non-empty folder (Folder1 contains Panel5 and nested Folder1) refuses when recursive=false.
        assert!(delete_panel_folder(&mut cfb, 0, Some("base"), "Folder1", false, false).is_err());

        // 2. Empty folder deletes cleanly with recursive=false and removes NameServer entry & group.
        let empty_f = create_folder(&mut cfb, 0, "Scratch\\EmptyLeaf").unwrap();
        let leaf_meta = folder_wep_meta(&crate::swx::stream(&mut cfb, &format!("{}/WindowEditorProperties", empty_f.storage_dir)).unwrap()).unwrap();
        let del_empty = delete_panel_folder(&mut cfb, 0, Some("base"), "Scratch\\EmptyLeaf", false, false).unwrap();
        assert_eq!(del_empty.name, "EmptyLeaf");
        assert!(del_empty.deleted_panels.is_empty());
        assert!(!cfb.exists(&empty_f.storage_dir));
        let ns_after_empty = load_ns(&mut cfb).unwrap();
        assert!(ns_after_empty.entry_name(leaf_meta.2).is_none());

        // 3. Create panels inside Scratch\Sub and delete recursively (no external refs).
        let p1 = create_panel(&mut cfb, 0, "TempA", Some("Scratch\\Sub")).unwrap();
        let p2 = create_panel(&mut cfb, 0, "TempB", Some("Scratch")).unwrap();
        let p1_props = read_panel_props(&mut cfb, 0, Some("base"), "Scratch\\Sub\\TempA").unwrap();
        assert!(delete_panel_folder(&mut cfb, 0, Some("base"), "Scratch", false, false).is_err());
        let del_rec = delete_panel_folder(&mut cfb, 0, Some("base"), "Scratch", true, false).unwrap();
        assert_eq!(del_rec.deleted_panels.len(), 2);
        assert_eq!(del_rec.deleted_subfolders.len(), 1);
        assert!(del_rec.dangling_references.is_empty());
        assert!(find_screen(&list_screens(&mut cfb, 0, false), Some("base"), &p1.name).is_err());
        assert!(find_screen(&list_screens(&mut cfb, 0, false), Some("base"), &p2.name).is_err());
        assert!(load_ns(&mut cfb).unwrap().entry_name(p1_props.name_id).is_none());

        // 4. Master panel folder recursive delete cleans MasterPanelManagerStream too.
        let m_sub = create_master_panel(&mut cfb, 0, "TempMaster", Some("MasterGroup")).unwrap();
        let del_m = delete_panel_folder(&mut cfb, 0, Some("master"), "MasterGroup", true, false).unwrap();
        assert_eq!(del_m.deleted_panels.len(), 1);
        let (_, mpm_after_m) = MasterPanelManager::load(&mut cfb, 0).unwrap();
        assert!(!mpm_after_m.nodes.iter().any(|n| matches!(n, MasterPanelNode::Master { id, .. } if *id == m_sub.id)));

        // Reopen CFB after clean deletes and verify 0 new validation errors.
        let bytes = crate::swx::into_bytes(cfb).unwrap();
        let mut reopened = cfb::CompoundFile::open(std::io::Cursor::new(bytes)).unwrap();
        let after_val = crate::vdz_validate::validate_cfb(&mut reopened, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
        assert_eq!(after_val.errors, before_val.errors, "new validation errors: {:?}", after_val.diagnostics);

        // 5. Folder containing a referenced panel (Energy) refuses when force=false, succeeds when force=true.
        move_panel(&mut reopened, 0, Some("base"), "Energy", Some("RefFolder")).unwrap();
        assert!(delete_panel_folder(&mut reopened, 0, Some("base"), "RefFolder", true, false).is_err());
        let del_forced = delete_panel_folder(&mut reopened, 0, Some("base"), "RefFolder", true, true).unwrap();
        assert!(!del_forced.dangling_references.is_empty());
        assert_eq!(del_forced.deleted_panels, vec!["RefFolder\\Energy".to_owned()]);
    }
}
