//! Detection of a process's dialogs (top-level windows of class `#32770`).
//!
//! A `MessageBox` (including `AfxMessageBox`) is identified by its text in a `Static` control with
//! id `0xFFFF` and buttons with standard IDs (`IDOK`..`IDCONTINUE`), distinguishing it from progress dialogs.

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, EnumWindows, GetClassNameW, GetDlgCtrlID, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogInfo {
    pub title: String,
    pub text: String,
    pub buttons: Vec<String>,
    pub message_box: bool,
}

pub(crate) fn class_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub(crate) fn text_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 2048];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let v = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    v.push(hwnd);
    BOOL(1)
}

struct PidCollector {
    pid: u32,
    out: Vec<HWND>,
}

unsafe extern "system" fn collect_for_pid(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let state = unsafe { &mut *(lparam.0 as *mut PidCollector) };
    let mut p = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut p)) };
    if p == state.pid {
        state.out.push(hwnd);
    }
    BOOL(1)
}

/// Top-level windows of process `pid` (visible or hidden).
pub(crate) fn top_windows_of(pid: u32) -> Vec<HWND> {
    let mut state = PidCollector { pid, out: Vec::new() };
    unsafe {
        let _ = EnumWindows(Some(collect_for_pid), LPARAM(&mut state as *mut PidCollector as isize));
    }
    state.out
}

/// All descendant windows of `hwnd`.
pub(crate) fn descendants_of(hwnd: HWND) -> Vec<HWND> {
    let mut children: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumChildWindows(Some(hwnd), Some(collect), LPARAM(&mut children as *mut Vec<HWND> as isize));
    }
    children
}

/// Visible top-level dialogs (`#32770`) of process `pid`.
pub fn dialogs_of(pid: u32) -> Vec<DialogInfo> {
    top_windows_of(pid)
        .into_iter()
        .filter(|&h| unsafe { IsWindowVisible(h) }.as_bool() && class_of(h) == "#32770")
        .map(describe)
        .collect()
}

/// The first visible `MessageBox` of the process, if any.
pub fn message_box_of(pid: u32) -> Option<DialogInfo> {
    dialogs_of(pid).into_iter().find(|d| d.message_box)
}

/// Describes a dialog and collects all its controls `(id, class, text_without_amp)` in a single
/// `EnumChildWindows` traversal (avoids walking and reading all children twice in `UiInstance::dialogs`).
pub(crate) fn describe_with_controls(hwnd: HWND) -> (DialogInfo, Vec<(i32, String, String)>) {
    let children = descendants_of(hwnd);
    let mut texts = Vec::new();
    let mut buttons = Vec::new();
    let mut controls = Vec::with_capacity(children.len());
    let mut has_msg_static = false;
    let mut has_std_button = false;
    let mut has_other = false;
    for c in children {
        let class = class_of(c);
        let id = unsafe { GetDlgCtrlID(c) };
        let t = text_of(c);
        if class.eq_ignore_ascii_case("Static") {
            if id == 0xFFFF {
                has_msg_static = true;
            }
            if !t.trim().is_empty() {
                texts.push(t.trim().to_owned());
            }
        } else if class.eq_ignore_ascii_case("Button") {
            if (1..=11).contains(&id) {
                has_std_button = true;
            }
            buttons.push(t.replace('&', ""));
        } else if class.to_ascii_lowercase().contains("progress") {
            has_other = true;
        }
        controls.push((id, class, t.replace('&', "")));
    }
    let info = DialogInfo {
        title: text_of(hwnd),
        text: texts.join(" "),
        buttons,
        message_box: has_msg_static && has_std_button && !has_other,
    };
    (info, controls)
}

pub(crate) fn describe(hwnd: HWND) -> DialogInfo {
    describe_with_controls(hwnd).0
}
