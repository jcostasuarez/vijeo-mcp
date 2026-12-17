//! Reading the Vijeo-Frame output window ("Feedback Zone").
//!
//! It is a standard `ListBox` with `LBS_HASSTRINGS` (id 102) inside bar id 711, so `LB_GETTEXT`
//! works cross-process without injection. It is located by control IDs rather than window title,
//! which depends on Vijeo's UI language. Vijeo clears it at the start of every build.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetDlgCtrlID, GetParent, GetWindowThreadProcessId, IsWindow, SendMessageTimeoutW, GA_ROOT, SMTO_ABORTIFHUNG, SMTO_BLOCK,
};

use crate::dialog::{class_of, descendants_of, top_windows_of};

const FEEDBACK_BAR_ID: i32 = 711;
const LISTBOX_ID: i32 = 102;
const LB_GETTEXT: u32 = 0x0189;
const LB_GETTEXTLEN: u32 = 0x018A;
const LB_GETCOUNT: u32 = 0x018B;
/// Per-message timeout: if Vijeo stops responding, stop reading.
const MSG_TIMEOUT_MS: u32 = 2000;

fn send(hwnd: HWND, msg: u32, w: usize, l: isize) -> Option<isize> {
    let mut result = 0usize;
    let ok = unsafe { SendMessageTimeoutW(hwnd, msg, WPARAM(w), LPARAM(l), SMTO_ABORTIFHUNG | SMTO_BLOCK, MSG_TIMEOUT_MS, Some(&mut result)) };
    (ok.0 != 0).then_some(result as isize)
}

/// Returns whether `hwnd` has an ancestor (within its root window) with control id `id`.
fn has_ancestor_id(hwnd: HWND, id: i32) -> bool {
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    let mut cur = unsafe { GetParent(hwnd) }.unwrap_or_default();
    while !cur.is_invalid() && cur != root {
        if unsafe { GetDlgCtrlID(cur) } == id {
            return true;
        }
        cur = unsafe { GetParent(cur) }.unwrap_or_default();
    }
    false
}

fn feedback_listbox(pid: u32) -> Option<HWND> {
    top_windows_of(pid).into_iter().flat_map(descendants_of).find(|&h| {
        class_of(h).eq_ignore_ascii_case("ListBox") && unsafe { GetDlgCtrlID(h) } == LISTBOX_ID && has_ancestor_id(h, FEEDBACK_BAR_ID)
    })
}

fn is_valid_listbox(h: HWND, pid: u32) -> bool {
    if !unsafe { IsWindow(Some(h)) }.as_bool() {
        return false;
    }
    let mut owner = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut owner)) };
    owner == pid
}

/// Resolves the Feedback Zone `HWND` for `pid`, reusing a per-PID cache validated with `IsWindow`.
fn cached_feedback_listbox(pid: u32) -> Option<HWND> {
    static CACHE: OnceLock<Mutex<BTreeMap<u32, isize>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
    if let Some(&raw) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&pid) {
        let h = HWND(raw as *mut _);
        if is_valid_listbox(h, pid) {
            return Some(h);
        }
    }
    let found = feedback_listbox(pid)?;
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|&p, &mut raw| p == pid || is_valid_listbox(HWND(raw as *mut _), p));
    map.insert(pid, found.0 as isize);
    Some(found)
}

/// Minimum UTF-16 character buffer when reading a `ListBox` line cross-process.
/// `SendMessageTimeoutW(LB_GETTEXT)` does not take a destination buffer length: if Vijeo clears or
/// replaces the line between `LB_GETTEXTLEN` and `LB_GETTEXT`, an exact-sized buffer (`len + 1`)
/// causes an out-of-bounds heap write (`0xc0000374 STATUS_HEAP_CORRUPTION`).
const MIN_LINE_BUF_CHARS: usize = 8192;

fn read_line(lb: HWND, index: usize) -> Option<String> {
    let len = send(lb, LB_GETTEXTLEN, index, 0)?;
    if len < 0 {
        return None;
    }
    let cap = (len as usize).saturating_add(1024).max(MIN_LINE_BUF_CHARS);
    let mut buf = vec![0u16; cap];
    let n = send(lb, LB_GETTEXT, index, buf.as_mut_ptr() as isize)?;
    if n < 0 {
        return None;
    }
    let n = (n as usize).min(buf.len());
    Some(String::from_utf16_lossy(&buf[..n]))
}

/// Synchronizes `lines` with a `ListBox` of `count` items, reading only newly appended lines when
/// the prefix is unchanged (avoids re-reading `0..count` on every build poll).
fn sync_lines(lines: &mut Vec<String>, count: usize, mut read_at: impl FnMut(usize) -> Option<String>) -> Option<()> {
    if count == 0 {
        lines.clear();
        return Some(());
    }
    let prev = lines.len();
    if prev > 0 && count >= prev {
        // Check the first and last previously read lines to detect if Vijeo cleared and refilled the ListBox.
        let first = read_at(0)?;
        let last_same = if prev == 1 {
            true
        } else {
            read_at(prev - 1)?.as_str() == lines[prev - 1].as_str()
        };
        if first == lines[0] && last_same {
            if count > prev {
                lines.reserve(count - prev);
                for i in prev..count {
                    lines.push(read_at(i)?);
                }
            }
            return Some(());
        }
        // Previous content changed: re-read everything, reusing `first`.
        lines.clear();
        lines.reserve(count);
        lines.push(first);
        for i in 1..count {
            lines.push(read_at(i)?);
        }
        return Some(());
    }
    lines.clear();
    lines.reserve(count);
    for i in 0..count {
        lines.push(read_at(i)?);
    }
    Some(())
}

/// Incremental Feedback Zone reader for repeated polling (builds, variable imports).
/// Caches the `ListBox` `HWND` (validated via `IsWindow`) and reads only new lines on each poll.
pub struct FeedbackReader {
    pid: u32,
    lines: Vec<String>,
}

impl FeedbackReader {
    pub fn new(pid: u32) -> Self {
        Self { pid, lines: Vec::new() }
    }

    /// Updates and returns all current lines in the Feedback Zone, or `None` if unresponsive.
    pub fn poll(&mut self) -> Option<&[String]> {
        let lb = cached_feedback_listbox(self.pid)?;
        let count = send(lb, LB_GETCOUNT, 0, 0)?.max(0) as usize;
        sync_lines(&mut self.lines, count, |i| read_line(lb, i))?;
        Some(&self.lines)
    }
}

/// Lines from the Feedback Zone of process `pid`. Returns `None` if the window is missing or unresponsive.
pub fn feedback_lines(pid: u32) -> Option<Vec<String>> {
    let lb = cached_feedback_listbox(pid)?;
    let count = send(lb, LB_GETCOUNT, 0, 0)?.max(0) as usize;
    let mut lines = Vec::with_capacity(count);
    for i in 0..count {
        lines.push(read_line(lb, i)?);
    }
    Some(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_sync_avoids_rereading_unchanged_lines() {
        let mut lines = Vec::new();
        let src1 = ["A", "B", "C", "D"];
        let mut reads = 0usize;
        sync_lines(&mut lines, src1.len(), |i| {
            reads += 1;
            Some(src1[i].to_owned())
        })
        .unwrap();
        assert_eq!(lines, ["A", "B", "C", "D"]);
        assert_eq!(reads, 4);

        // Unchanged: checks only the first and last line (2 reads instead of 4).
        reads = 0;
        sync_lines(&mut lines, src1.len(), |i| {
            reads += 1;
            Some(src1[i].to_owned())
        })
        .unwrap();
        assert_eq!(reads, 2);

        // 2 lines appended: reads first, previous last, and the 2 new lines (4 instead of 6).
        let src2 = ["A", "B", "C", "D", "E", "F"];
        reads = 0;
        sync_lines(&mut lines, src2.len(), |i| {
            reads += 1;
            Some(src2[i].to_owned())
        })
        .unwrap();
        assert_eq!(lines, ["A", "B", "C", "D", "E", "F"]);
        assert_eq!(reads, 4);

        // Vijeo clears and rewrites with the same line count: detected and re-read in full.
        let src3 = ["X", "Y", "Z", "W", "Q", "R"];
        reads = 0;
        sync_lines(&mut lines, src3.len(), |i| {
            reads += 1;
            Some(src3[i].to_owned())
        })
        .unwrap();
        assert_eq!(lines, ["X", "Y", "Z", "W", "Q", "R"]);
        assert_eq!(reads, 7); // 2 checks + 5 remaining (index 0 is reused)

        // Vijeo clears to 0 lines: 0 reads.
        reads = 0;
        sync_lines(&mut lines, 0, |_| {
            reads += 1;
            None
        })
        .unwrap();
        assert!(lines.is_empty());
        assert_eq!(reads, 0);
    }
}
