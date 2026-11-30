//! Regular `Vijeo-Frame.exe` instance: launched as an executable (`/Import <vdz>`), not via COM.
//!
//! COM instances start with `-Embedding`, which puts Vijeo into SoMachine (MSD) mode and adds an
//! unaddressed SoMachine network to every target (spurious `Error 1331`, inventory §12.9). This
//! instance stays in normal mode and is driven like a user: menu commands (`WM_COMMAND`) to the
//! main frame and `BM_CLICK` on dialog buttons. Only windows belonging to the launched process are touched.

use std::ffi::OsStr;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use vijeo_core::{VijeoError, VijeoResult};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    GetDlgCtrlID, GetParent, GetWindowThreadProcessId, IsWindow, IsWindowVisible, PostMessageW, EN_KILLFOCUS, SendMessageTimeoutW, BM_CLICK, CBN_CLOSEUP, CBN_SELCHANGE, CBN_SELENDOK, CB_GETCOUNT,
    CB_GETLBTEXT, CB_GETLBTEXTLEN, CB_SETCURSEL, SMTO_ABORTIFHUNG, SMTO_BLOCK, WM_CLOSE, WM_COMMAND, WM_SETTEXT,
};

use crate::dialog::{class_of, describe_with_controls, descendants_of, text_of, top_windows_of, DialogInfo};

/// A control inside a dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiControl {
    pub id: i32,
    pub class: String,
    pub text: String,
}

/// A visible dialog (`#32770`) of the instance.
#[derive(Debug, Clone)]
pub struct UiDialog {
    /// `HWND` as an integer (`HWND` is not `Send`).
    hwnd: isize,
    pub info: DialogInfo,
    pub controls: Vec<UiControl>,
}

impl UiDialog {
    /// Windowless dialog for unit-testing dialog response logic (`click` is a no-op).
    #[doc(hidden)]
    pub fn for_test(info: DialogInfo, controls: Vec<UiControl>) -> Self {
        Self { hwnd: 0, info, controls }
    }

    /// Control IDs of its buttons (including checkboxes).
    pub fn button_ids(&self) -> Vec<i32> {
        self.controls.iter().filter(|c| c.class.eq_ignore_ascii_case("Button")).map(|c| c.id).collect()
    }

    pub fn has_control(&self, id: i32) -> bool {
        self.controls.iter().any(|c| c.id == id)
    }

    /// Clicks button `id` (async `BM_CLICK`: `WM_COMMAND IDOK` alone is not enough for Vijeo dialogs).
    pub fn click(&self, id: i32) -> bool {
        if self.hwnd == 0 {
            return false;
        }
        let Some(b) = descendants_of(hwnd(self.hwnd)).into_iter().find(|&c| unsafe { GetDlgCtrlID(c) } == id && class_of(c).eq_ignore_ascii_case("Button")) else {
            return false;
        };
        unsafe { PostMessageW(Some(b), BM_CLICK, WPARAM(0), LPARAM(0)) }.is_ok()
    }

    fn control(&self, id: i32, class: &str) -> Option<HWND> {
        if self.hwnd == 0 {
            return None;
        }
        descendants_of(hwnd(self.hwnd))
            .into_iter()
            .find(|&c| unsafe { GetDlgCtrlID(c) } == id && class_of(c).eq_ignore_ascii_case(class) && unsafe { IsWindowVisible(c) }.as_bool())
    }

    /// Writes `text` to control `id` of class `class` (`WM_SETTEXT`; Windows marshals the string cross-process).
    pub fn set_text(&self, id: i32, class: &str, text: &str) -> bool {
        let Some(c) = self.control(id, class) else { return false };
        let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
        send(c, WM_SETTEXT, 0, wide.as_ptr() as isize).is_some()
    }

    /// Like [`UiDialog::set_text`] and also notifies the dialog that the field lost focus
    /// (`EN_KILLFOCUS`): Vijeo wizards read project or target names on that notification.
    pub fn enter_text(&self, id: i32, text: &str) -> bool {
        let Some(c) = self.control(id, "Edit") else { return false };
        let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
        let parent = unsafe { GetParent(c) }.unwrap_or(hwnd(self.hwnd));
        send(c, WM_SETTEXT, 0, wide.as_ptr() as isize).is_some() && send(parent, WM_COMMAND, ((EN_KILLFOCUS as usize) << 16) | (id as u16 as usize), c.0 as isize).is_some()
    }

    /// Text of control `id` of class `class`.
    pub fn text_of(&self, id: i32, class: &str) -> Option<String> {
        self.control(id, class).map(text_of)
    }

    /// Items of combo box `id` (`CB_GETLBTEXT`, which Windows also marshals cross-process).
    pub fn combo_items(&self, id: i32) -> Vec<String> {
        let Some(c) = self.control(id, "ComboBox") else { return Vec::new() };
        let n = send(c, CB_GETCOUNT, 0, 0).unwrap_or(0).max(0) as usize;
        (0..n)
            .map(|i| {
                let len = send(c, CB_GETLBTEXTLEN, i, 0).unwrap_or(0).max(0) as usize;
                let mut buf = vec![0u16; len.saturating_add(1024).max(4096)];
                let got = send(c, CB_GETLBTEXT, i, buf.as_mut_ptr() as isize).unwrap_or(0).max(0) as usize;
                String::from_utf16_lossy(&buf[..got.min(buf.len())])
            })
            .collect()
    }

    /// Selects item `index` of combo box `id` as a user would. `CB_SETCURSEL` only updates the visual
    /// selection: the dialog updates its internal state (e.g., file type in a `Save As` dialog) via
    /// `CBN_SELENDOK` + `CBN_SELCHANGE` + `CBN_CLOSEUP` notifications (verified with Export Project).
    pub fn select(&self, id: i32, index: usize) -> bool {
        let Some(c) = self.control(id, "ComboBox") else { return false };
        let d = hwnd(self.hwnd);
        let notify = |code: u32| send(d, WM_COMMAND, ((code as usize) << 16) | (id as u16 as usize), c.0 as isize);
        send(c, CB_SETCURSEL, index, 0).is_some_and(|r| r == index as isize)
            && notify(CBN_SELENDOK).is_some()
            && notify(CBN_SELCHANGE).is_some()
            && notify(CBN_CLOSEUP).is_some()
    }

    /// Sets the IP address of control `id` (`SysIPAddress32`): `IPM_SETADDRESS` carries the address
    /// directly in the message payload, so it works cross-process.
    pub fn set_ip(&self, id: i32, ip: [u8; 4]) -> bool {
        let Some(c) = self.control(id, "SysIPAddress32") else { return false };
        let packed = u32::from_be_bytes(ip) as isize;
        send(c, IPM_SETADDRESS, 0, packed).is_some()
    }

    /// Items of list box `id` (`LB_GETTEXT`, marshaled cross-process when the list stores strings).
    pub fn list_items(&self, id: i32) -> Vec<String> {
        let Some(c) = self.control(id, "ListBox") else { return Vec::new() };
        let n = send(c, LB_GETCOUNT, 0, 0).unwrap_or(0).max(0) as usize;
        (0..n)
            .map(|i| {
                let len = send(c, LB_GETTEXTLEN, i, 0).unwrap_or(0).max(0) as usize;
                let mut buf = vec![0u16; len.saturating_add(1024).max(4096)];
                let got = send(c, LB_GETTEXT, i, buf.as_mut_ptr() as isize).unwrap_or(0).max(0) as usize;
                String::from_utf16_lossy(&buf[..got.min(buf.len())])
            })
            .collect()
    }

    /// Selects item `index` of list box `id` like a user: `LB_SETCURSEL` plus the `LBN_SELCHANGE`
    /// notification to the dialog (without it the dialog does not react, same as with combo boxes).
    pub fn list_select(&self, id: i32, index: usize) -> bool {
        let Some(c) = self.control(id, "ListBox") else { return false };
        let d = hwnd(self.hwnd);
        send(c, LB_SETCURSEL, index, 0).is_some_and(|r| r == index as isize) && send(d, WM_COMMAND, ((LBN_SELCHANGE as usize) << 16) | (id as u16 as usize), c.0 as isize).is_some()
    }

    /// Presses button `id` via `WM_COMMAND BN_CLICKED`. File dialogs ignore `BM_CLICK` when they
    /// are not the active window; Vijeo's own dialogs do the opposite (see [`UiDialog::click`]).
    pub fn press(&self, id: i32) -> bool {
        let Some(b) = self.control(id, "Button") else { return false };
        unsafe { PostMessageW(Some(hwnd(self.hwnd)), WM_COMMAND, WPARAM(id as u16 as usize), LPARAM(b.0 as isize)) }.is_ok()
    }
}

/// `WM_USER + 101`.
const IPM_SETADDRESS: u32 = 0x0465;
const LB_SETCURSEL: u32 = 0x0186;
const LB_GETTEXT: u32 = 0x0189;
const LB_GETTEXTLEN: u32 = 0x018A;
const LB_GETCOUNT: u32 = 0x018B;
const LBN_SELCHANGE: u32 = 1;

/// `SendMessageTimeout` (5 s, without waiting if the target thread is hung): `None` if unresponsive.
fn send(h: HWND, msg: u32, w: usize, l: isize) -> Option<isize> {
    let mut result = 0usize;
    let ok = unsafe { SendMessageTimeoutW(h, msg, WPARAM(w), LPARAM(l), SMTO_ABORTIFHUNG | SMTO_BLOCK, 5000, Some(&mut result)) };
    (ok.0 != 0).then_some(result as isize)
}

fn hwnd(v: isize) -> HWND {
    HWND(v as *mut _)
}

pub struct UiInstance {
    child: Child,
    /// Cached main frame `HWND` (0 if not yet located or invalidated).
    frame_hwnd: AtomicIsize,
}

impl UiInstance {
    /// Launches `exe` with `args` without inheriting stdio (the MCP server owns its stdio channel).
    pub fn launch<I, S>(exe: &Path, args: I) -> VijeoResult<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let child = Command::new(exe)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| VijeoError::Internal(format!("could not launch {}: {e}", exe.display())))?;
        tracing::info!(pid = child.id(), "Vijeo-Frame launched as executable");
        // Ensure it exits with the MCP server even on abrupt termination (bypassing Drop/shutdown).
        if !crate::process::tie_to_this_process(HANDLE(child.as_raw_handle())) {
            tracing::warn!(pid = child.id(), "could not bind Vijeo-Frame to MCP job: if MCP crashes, it will remain open");
        }
        Ok(Self { child, frame_hwnd: AtomicIsize::new(0) })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn visible_tops(&self) -> Vec<HWND> {
        top_windows_of(self.pid()).into_iter().filter(|&h| unsafe { IsWindowVisible(h) }.as_bool()).collect()
    }

    /// Main frame: the first visible titled window that is not a dialog.
    /// Cached and validated via `IsWindow`/`IsWindowVisible`/PID before scanning `EnumWindows`.
    fn frame(&self) -> Option<HWND> {
        let cached = self.frame_hwnd.load(Ordering::Relaxed);
        if cached != 0 {
            let h = hwnd(cached);
            if unsafe { IsWindow(Some(h)).as_bool() && IsWindowVisible(h).as_bool() } {
                let mut pid = 0u32;
                unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
                if pid == self.pid() {
                    return Some(h);
                }
            }
            self.frame_hwnd.store(0, Ordering::Relaxed);
        }
        let found = self.visible_tops().into_iter().find(|&h| class_of(h) != "#32770" && !text_of(h).is_empty());
        if let Some(h) = found {
            self.frame_hwnd.store(h.0 as isize, Ordering::Relaxed);
        }
        found
    }

    /// Main frame title (`<Project> - Vijeo-Frame - [<target> - <panel>]`).
    pub fn title(&self) -> Option<String> {
        self.frame().map(text_of)
    }

    /// Visible dialogs of the instance (a single `EnumChildWindows` traversal per dialog).
    pub fn dialogs(&self) -> Vec<UiDialog> {
        self.visible_tops()
            .into_iter()
            .filter(|&h| class_of(h) == "#32770")
            .map(|h| {
                let (info, raw_controls) = describe_with_controls(h);
                UiDialog {
                    hwnd: h.0 as isize,
                    info,
                    controls: raw_controls.into_iter().map(|(id, class, text)| UiControl { id, class, text }).collect(),
                }
            })
            .collect()
    }

    /// Focuses the active document (the open panel editor), as if clicked: Copy, Cut, and Paste
    /// act on whatever has focus, and with the Navigator focused they would copy/paste the whole panel.
    /// Returns `false` if no document is open.
    pub fn focus_active_document(&self) -> bool {
        const WM_MDIGETACTIVE: u32 = 0x0229;
        let Some(frame) = self.frame() else { return false };
        let Some(client) = descendants_of(frame).into_iter().find(|&h| class_of(h).eq_ignore_ascii_case("MDIClient")) else { return false };
        let Some(child) = send(client, WM_MDIGETACTIVE, 0, 0).filter(|&c| c != 0) else { return false };
        let theirs = unsafe { GetWindowThreadProcessId(frame, None) };
        let mine = unsafe { GetCurrentThreadId() };
        if theirs == 0 || !unsafe { AttachThreadInput(mine, theirs, true) }.as_bool() {
            return false;
        }
        // The MDI child frame forwards focus to its view.
        let _ = unsafe { SetFocus(Some(hwnd(child))) };
        let _ = unsafe { AttachThreadInput(mine, theirs, false) };
        true
    }

    /// Sends menu command `id` to the main frame and waits for Vijeo to finish (up to `timeout`).
    /// Returns `false` if there is no frame or it timed out (e.g., because the command opened a modal dialog).
    pub fn command_sync(&self, id: u16, timeout: Duration) -> bool {
        let Some(f) = self.frame() else { return false };
        let mut result = 0usize;
        let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
        let ok = unsafe { SendMessageTimeoutW(f, WM_COMMAND, WPARAM(id as usize), LPARAM(0), SMTO_ABORTIFHUNG | SMTO_BLOCK, ms, Some(&mut result)) };
        ok.0 != 0
    }

    /// Returns whether the UI thread is processing messages (not blocked in a command).
    pub fn responsive(&self) -> bool {
        self.frame().is_some_and(|f| send(f, 0 /* WM_NULL */, 0, 0).is_some())
    }

    /// Posts menu command `id` to the main frame. Returns `false` if there is no frame.
    pub fn command(&self, id: u16) -> bool {
        self.frame().is_some_and(|f| unsafe { PostMessageW(Some(f), WM_COMMAND, WPARAM(id as usize), LPARAM(0)) }.is_ok())
    }

    /// Asks the main frame to close (`WM_CLOSE`) and waits for the process to exit.
    pub fn close(&mut self, timeout: Duration) -> bool {
        if let Some(f) = self.frame() {
            let _ = unsafe { PostMessageW(Some(f), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
        self.wait_exit(timeout)
    }

    pub fn wait_exit(&mut self, timeout: Duration) -> bool {
        const STEPS_MS: [u64; 4] = [25, 50, 100, 200];
        let t = Instant::now();
        let mut step = 0usize;
        while self.is_alive() {
            if t.elapsed() >= timeout {
                return false;
            }
            let ms = STEPS_MS[step.min(STEPS_MS.len() - 1)];
            step += 1;
            std::thread::sleep(Duration::from_millis(ms));
        }
        true
    }

    pub fn kill(&mut self) {
        if self.is_alive() {
            tracing::warn!(pid = self.pid(), "terminating regular Vijeo instance");
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Drop for UiInstance {
    fn drop(&mut self) {
        self.kill();
    }
}
