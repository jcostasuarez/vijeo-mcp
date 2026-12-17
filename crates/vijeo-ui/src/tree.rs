//! Navigator tree (`SysTreeView32`) of a regular Vijeo-Frame instance.
//!
//! TreeView messages carrying structs are not marshaled across processes: `TVITEMW` is written
//! into Vijeo's address space (`VirtualAllocEx`) using the 32-bit layout, because `Vijeo-Frame.exe`
//! 6.3 is a 32-bit process. Used only with instances launched by the MCP server.

use std::ffi::c_void;
use std::sync::Mutex;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
use windows::Win32::System::Memory::{VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_DELETE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetDlgCtrlID, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, GA_ROOT, SendMessageTimeoutW, SMTO_ABORTIFHUNG, SMTO_BLOCK, WM_KEYDOWN, WM_KEYUP, WM_SETTEXT,
};

use crate::dialog::{class_of, descendants_of, top_windows_of};

const TVM_EXPAND: u32 = 0x1102;
const TVE_EXPAND: usize = 2;
const TVM_GETNEXTITEM: u32 = 0x110A;
const TVM_SELECTITEM: u32 = 0x110B;
const TVM_ENDEDITLABELNOW: u32 = 0x1116;
const TVM_GETITEMW: u32 = 0x113E;
const TVM_EDITLABELW: u32 = 0x1141;
const TVGN_ROOT: usize = 0;
const TVGN_NEXT: usize = 1;
const TVGN_CHILD: usize = 4;
const TVGN_CARET: usize = 9;
const TVIF_TEXT: u32 = 1;
/// 32-bit `TVITEMW`: 10 fields of 4 bytes.
const TVITEM32_LEN: usize = 40;
const TEXT_CHARS: usize = 512;

fn send(h: HWND, msg: u32, w: usize, l: isize) -> Option<isize> {
    let mut result = 0usize;
    let ok = unsafe { SendMessageTimeoutW(h, msg, WPARAM(w), LPARAM(l), SMTO_ABORTIFHUNG | SMTO_BLOCK, 5000, Some(&mut result)) };
    (ok.0 != 0).then_some(result as isize)
}

/// Memory allocated in another process; freed on drop.
/// Stores handle and address as integers so it can be reused inside `RemoteTree` (`Send + Sync`).
struct RemoteBuf {
    process: isize,
    addr: usize,
}

impl RemoteBuf {
    fn new(pid: u32, len: usize) -> Option<Self> {
        let process = unsafe { OpenProcess(PROCESS_VM_OPERATION | PROCESS_VM_READ | PROCESS_VM_WRITE | PROCESS_QUERY_INFORMATION, false, pid) }.ok()?;
        let addr = unsafe { VirtualAllocEx(process, None, len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
        if addr.is_null() {
            let _ = unsafe { CloseHandle(process) };
            return None;
        }
        Some(Self { process: process.0 as isize, addr: addr as usize })
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.process as *mut c_void)
    }

    fn ptr(&self) -> *mut c_void {
        self.addr as *mut c_void
    }

    fn write(&self, offset: usize, bytes: &[u8]) -> bool {
        unsafe { WriteProcessMemory(self.handle(), self.ptr().add(offset), bytes.as_ptr().cast(), bytes.len(), None) }.is_ok()
    }

    fn read(&self, offset: usize, len: usize) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; len];
        unsafe { ReadProcessMemory(self.handle(), self.ptr().add(offset), buf.as_mut_ptr().cast(), len, None) }.ok()?;
        Some(buf)
    }

    fn addr32(&self, offset: usize) -> u32 {
        self.addr as u32 + offset as u32
    }
}

impl Drop for RemoteBuf {
    fn drop(&mut self) {
        unsafe {
            let _ = VirtualFreeEx(self.handle(), self.ptr(), 0, MEM_RELEASE);
            let _ = CloseHandle(self.handle());
        }
    }
}

/// Tree item handle (`HTREEITEM` in the remote process).
pub type TreeItem = isize;

/// A `SysTreeView32` in process `pid`, located by its control ID (the project Navigator is 2001).
/// Reuses a single `RemoteBuf` (`OpenProcess` + `VirtualAllocEx`) to read text from all nodes.
pub struct RemoteTree {
    hwnd: isize,
    pid: u32,
    buf: Mutex<Option<RemoteBuf>>,
}

impl RemoteTree {
    pub fn find(pid: u32, ctrl_id: i32) -> Option<Self> {
        top_windows_of(pid)
            .into_iter()
            .flat_map(descendants_of)
            .find(|&h| class_of(h).eq_ignore_ascii_case("SysTreeView32") && unsafe { GetDlgCtrlID(h) } == ctrl_id)
            .map(|h| Self { hwnd: h.0 as isize, pid, buf: Mutex::new(None) })
    }

    /// All `SysTreeView32` controls in the instance: (control ID, visible, root labels). Diagnostic helper.
    pub fn describe_all(pid: u32) -> Vec<(i32, bool, Vec<String>)> {
        top_windows_of(pid)
            .into_iter()
            .flat_map(descendants_of)
            .filter(|&h| class_of(h).eq_ignore_ascii_case("SysTreeView32"))
            .map(|h| {
                let t = Self { hwnd: h.0 as isize, pid, buf: Mutex::new(None) };
                let mut roots = Vec::new();
                let mut cur = t.root();
                while let Some(r) = cur {
                    roots.push(t.text(r).unwrap_or_default());
                    cur = t.next(TVGN_NEXT, r);
                    if roots.len() > 50 {
                        break;
                    }
                }
                (unsafe { GetDlgCtrlID(h) }, unsafe { IsWindowVisible(h) }.as_bool(), roots)
            })
            .collect()
    }

    fn h(&self) -> HWND {
        HWND(self.hwnd as *mut _)
    }

    fn next(&self, code: usize, item: TreeItem) -> Option<TreeItem> {
        send(self.h(), TVM_GETNEXTITEM, code, item).filter(|&i| i != 0)
    }

    pub fn root(&self) -> Option<TreeItem> {
        self.next(TVGN_ROOT, 0)
    }

    pub fn children(&self, item: TreeItem) -> Vec<TreeItem> {
        let mut out = Vec::new();
        let mut cur = self.next(TVGN_CHILD, item);
        while let Some(c) = cur {
            out.push(c);
            if out.len() > 10_000 {
                break;
            }
            cur = self.next(TVGN_NEXT, c);
        }
        out
    }

    pub fn text(&self, item: TreeItem) -> Option<String> {
        let mut slot = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(RemoteBuf::new(self.pid, TVITEM32_LEN + TEXT_CHARS * 2)?);
        }
        let buf = slot.as_ref().unwrap();
        // 40 bytes of TVITEMW + 2 NUL bytes at the start of the text buffer to avoid stale data from the previous node.
        let mut tv = [0u8; TVITEM32_LEN + 2];
        tv[0..4].copy_from_slice(&TVIF_TEXT.to_le_bytes());
        tv[4..8].copy_from_slice(&(item as u32).to_le_bytes());
        tv[16..20].copy_from_slice(&buf.addr32(TVITEM32_LEN).to_le_bytes());
        tv[20..24].copy_from_slice(&(TEXT_CHARS as u32).to_le_bytes());
        if !buf.write(0, &tv) || send(self.h(), TVM_GETITEMW, 0, buf.addr as isize)? == 0 {
            return None;
        }
        let bytes = buf.read(TVITEM32_LEN, TEXT_CHARS * 2)?;
        let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).take_while(|&u| u != 0).collect();
        Some(String::from_utf16_lossy(&units))
    }

    pub fn select(&self, item: TreeItem) -> bool {
        send(self.h(), TVM_SELECTITEM, TVGN_CARET, item).is_some_and(|r| r != 0)
    }

    /// Renames via inline label editing: `TVM_EDITLABEL` -> text -> `TVM_ENDEDITLABELNOW`. The Navigator
    /// receives `TVN_ENDLABELEDIT` and applies the name (or rejects it and keeps the old one). `TVM_EDITLABEL`
    /// only opens the edit box if the tree has focus (after opening a panel, focus was on the editor and it returned 0).
    pub fn rename(&self, item: TreeItem, name: &str) -> bool {
        if !self.focus(item) {
            return false;
        }
        let Some(edit) = send(self.h(), TVM_EDITLABELW, 0, item).filter(|&e| e != 0) else { return false };
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        send(HWND(edit as *mut _), WM_SETTEXT, 0, wide.as_ptr() as isize).is_some() && send(self.h(), TVM_ENDEDITLABELNOW, 0, 0).is_some()
    }

    /// Expands `item` (the Navigator populates some nodes lazily on expansion).
    pub fn expand(&self, item: TreeItem) -> bool {
        send(self.h(), TVM_EXPAND, TVE_EXPAND, item).is_some()
    }

    /// Selects `item`, focuses the tree, and presses Delete, just like a user (the Navigator opens its
    /// confirmation dialog; sending `WM_COMMAND` Delete to the main frame fails when focus is in the panel editor).
    pub fn press_delete(&self, item: TreeItem) -> bool {
        self.press_key(item, VK_DELETE.0, 0x53)
    }

    /// Selects `item`, focuses the tree, and presses Enter (opens the panel, like double-clicking).
    pub fn press_enter(&self, item: TreeItem) -> bool {
        self.press_key(item, VK_RETURN.0, 0x1C)
    }

    /// Selects `item` and focuses the tree, as if clicked: menu commands that depend on the Navigator
    /// selection (e.g., Import Variables) are only enabled while the tree has focus.
    ///
    /// First sends `WM_MOUSEACTIVATE` like a real click (bubbles up to parents) so the Navigator becomes
    /// the frame's active pane. Without this, once Vijeo activates another pane (such as the Feedback Zone
    /// during variable import or build), MFC considers Navigator commands disabled and drops `WM_COMMAND` (verified live).
    pub fn focus(&self, item: TreeItem) -> bool {
        if !self.select(item) {
            return false;
        }
        const WM_MOUSEACTIVATE: u32 = 0x0021;
        const WM_LBUTTONDOWN: isize = 0x0201;
        const HTCLIENT: isize = 1;
        let root = unsafe { GetAncestor(self.h(), GA_ROOT) };
        let _ = send(self.h(), WM_MOUSEACTIVATE, root.0 as usize, HTCLIENT | (WM_LBUTTONDOWN << 16));
        let theirs = unsafe { GetWindowThreadProcessId(self.h(), None) };
        let mine = unsafe { GetCurrentThreadId() };
        if theirs == 0 || !unsafe { AttachThreadInput(mine, theirs, true) }.as_bool() {
            return false;
        }
        let _ = unsafe { SetFocus(Some(self.h())) };
        let _ = unsafe { AttachThreadInput(mine, theirs, false) };
        true
    }

    /// Sends `WM_KEYDOWN`/`WM_KEYUP` for key `vk` (scan code `scan`) with focus on the tree.
    fn press_key(&self, item: TreeItem, vk: u16, scan: u32) -> bool {
        if !self.focus(item) {
            return false;
        }
        let w = WPARAM(vk as usize);
        let extended = if vk == VK_DELETE.0 { 0x0100_0000 } else { 0 };
        let down = 1 | (scan << 16) | extended;
        let up = down | 0xC000_0000;
        unsafe { PostMessageW(Some(self.h()), WM_KEYDOWN, w, LPARAM(down as isize)).is_ok() && PostMessageW(Some(self.h()), WM_KEYUP, w, LPARAM(up as isize)).is_ok() }
    }

    /// Currently selected item.
    pub fn caret(&self) -> Option<TreeItem> {
        self.next(TVGN_CARET, 0)
    }
}
