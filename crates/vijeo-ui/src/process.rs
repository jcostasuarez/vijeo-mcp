//! Vijeo processes: locate by name, check liveness, terminate, and bind to the MCP server.

use std::collections::HashSet;
use std::sync::OnceLock;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, STILL_ACTIVE};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

pub const VIJEO_FRAME_EXE: &str = "Vijeo-Frame.exe";

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProcEntry {
    pub pid: u32,
    pub parent: u32,
    pub exe: String,
}

/// Snapshot of all running processes.
pub fn snapshot() -> Vec<ProcEntry> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let snap = Handle(snap);
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap.0, &mut e).is_ok();
        while ok {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            out.push(ProcEntry { pid: e.th32ProcessID, parent: e.th32ParentProcessID, exe: String::from_utf16_lossy(&e.szExeFile[..len]) });
            ok = Process32NextW(snap.0, &mut e).is_ok();
        }
    }
    out
}

/// PIDs of processes whose executable name matches `exe` (case-insensitive).
pub fn pids_by_name(exe: &str) -> HashSet<u32> {
    snapshot().into_iter().filter(|p| p.exe.eq_ignore_ascii_case(exe)).map(|p| p.pid).collect()
}

pub fn is_alive(pid: u32) -> bool {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let h = Handle(h);
        let mut code = 0u32;
        GetExitCodeProcess(h.0, &mut code).is_ok() && code == STILL_ACTIVE.0 as u32
    }
}

/// Terminates the process and waits up to 5 s for it to exit. Returns whether it is gone.
pub fn kill(pid: u32) -> bool {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid) else {
            return !is_alive(pid);
        };
        let h = Handle(h);
        let _ = TerminateProcess(h.0, 1);
        let _ = WaitForSingleObject(h.0, 5000);
    }
    !is_alive(pid)
}

/// Job object with `KILL_ON_JOB_CLOSE`: Windows terminates its processes (and any children they spawn)
/// when its last handle is closed, even if the MCP server crashes abruptly. The handle is stored as an
/// integer because `HANDLE` is not `Send`.
pub struct Job(isize);

impl Job {
    pub fn new() -> Option<Self> {
        unsafe {
            let h = CreateJobObjectW(None, PCWSTR::null()).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set = SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if set.is_err() {
                let _ = CloseHandle(h);
                return None;
            }
            Some(Self(h.0 as isize))
        }
    }

    /// Assigns the process to the job. Fails if already in a job that does not allow nesting (Windows 7 or earlier).
    pub fn assign(&self, process: HANDLE) -> bool {
        unsafe { AssignProcessToJobObject(HANDLE(self.0 as *mut _), process) }.is_ok()
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(HANDLE(self.0 as *mut _));
        }
    }
}

/// Binds the process to the MCP server: its job handle is never closed (`static` items are never dropped),
/// so Windows terminates it whenever the MCP server exits, by any means. Returns `false` on failure.
pub fn tie_to_this_process(process: HANDLE) -> bool {
    static JOB: OnceLock<Option<Job>> = OnceLock::new();
    JOB.get_or_init(|| {
        let job = Job::new();
        if job.is_none() {
            tracing::warn!("could not create job object: Vijeo instances will survive if the MCP server crashes");
        }
        job
    })
    .as_ref()
    .is_some_and(|j| j.assign(process))
}

/// [`tie_to_this_process`] for a process spawned with `std::process::Command`.
pub fn tie_child(child: &std::process::Child) -> bool {
    use std::os::windows::io::AsRawHandle;
    tie_to_this_process(HANDLE(child.as_raw_handle()))
}

/// Sends a file to the Recycle Bin (`SHFileOperationW` with `FOF_ALLOWUNDO`, no dialogs), so it can
/// be recovered from there. Fails if the file is not deleted.
pub fn recycle(path: &std::path::Path) -> vijeo_core::VijeoResult<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW};
    // pFrom: double-NUL-terminated list of paths.
    let mut from: Vec<u16> = path.as_os_str().encode_wide().collect();
    from.extend([0, 0]);
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO.0 | FOF_NOCONFIRMATION.0 | FOF_NOERRORUI.0 | FOF_SILENT.0) as u16,
        ..Default::default()
    };
    // SAFETY: `from` (double-NUL-terminated) outlives the call; the rest of the struct is valid.
    let rc = unsafe { SHFileOperationW(&mut op) };
    if rc != 0 || op.fAnyOperationsAborted.as_bool() || path.exists() {
        return Err(vijeo_core::VijeoError::io(path, format!("could not send to Recycle Bin (code {rc:#x})")));
    }
    Ok(())
}

/// Launches a program for the user **without** binding it to the MCP server: it stays open after the MCP server exits.
/// Inherits no handles (with `std::process::Command` it would inherit the MCP's stdio pipes and the client would not
/// see stdout close while the window remained open: verified). Requests breakaway from any job the MCP runs in (if its
/// client placed it in one), falling back to a normal launch if that job disallows breakaway. Returns the PID.
pub fn launch_detached(exe: &std::path::Path, args: &[&std::ffi::OsStr]) -> vijeo_core::VijeoResult<u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PWSTR;
    use windows::Win32::System::Threading::{CreateProcessW, CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW};
    // Like `std::process::Command`: quote only arguments containing whitespace (paths; no embedded quotes).
    let mut line: Vec<u16> = Vec::new();
    for (i, a) in std::iter::once(exe.as_os_str()).chain(args.iter().copied()).enumerate() {
        if i > 0 {
            line.push(u16::from(b' '));
        }
        let quote = i == 0 || a.encode_wide().any(|c| c == u16::from(b' ') || c == u16::from(b'\t'));
        if quote {
            line.push(u16::from(b'"'));
        }
        line.extend(a.encode_wide());
        if quote {
            line.push(u16::from(b'"'));
        }
    }
    line.push(0);
    // Without STARTF_USESTDHANDLES, Windows copies the parent's standard handles to a console program even when
    // handle inheritance is disabled; pass null handles explicitly.
    let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, dwFlags: STARTF_USESTDHANDLES, ..Default::default() };
    let mut last = None;
    for flags in [CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP] {
        let mut pi = PROCESS_INFORMATION::default();
        let mut buf = line.clone();
        // SAFETY: `buf` (NUL-terminated) outlives the call; `si` and `pi` are valid structs.
        match unsafe { CreateProcessW(PCWSTR::null(), Some(PWSTR(buf.as_mut_ptr())), None, None, false, flags, None, PCWSTR::null(), &si, &mut pi) } {
            Ok(()) => {
                // SAFETY: handles just returned by CreateProcessW and not used again.
                unsafe {
                    let _ = CloseHandle(pi.hThread);
                    let _ = CloseHandle(pi.hProcess);
                }
                tracing::info!(pid = pi.dwProcessId, "launched for user, detached from MCP");
                return Ok(pi.dwProcessId);
            }
            Err(e) => last = Some(e),
        }
    }
    Err(vijeo_core::VijeoError::Internal(format!("could not launch {}: {}", exe.display(), last.map(|e| e.message()).unwrap_or_default())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    /// Launches a short ping detached: it stays alive after returning and can be killed by PID. That it does not hold
    /// the spawner's pipes can be verified with `cargo test -p vijeo-ui detached | cat`, which must finish immediately.
    #[test]
    fn detached_launch_survives_and_has_a_pid() {
        let ping = std::path::Path::new(r"C:\Windows\System32\PING.EXE");
        let pid = launch_detached(ping, &[std::ffi::OsStr::new("-n"), std::ffi::OsStr::new("8"), std::ffi::OsStr::new("127.0.0.1")]).unwrap();
        assert!(pid != 0 && is_alive(pid));
        assert!(launch_detached(std::path::Path::new(r"C:\does\not_exist.exe"), &[]).is_err());
    }

    #[test]
    fn closing_the_job_kills_its_processes() {
        let mut child = Command::new("ping.exe").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
        let job = Job::new().expect("job object");
        assert!(job.assign(HANDLE(child.as_raw_handle())));
        assert!(child.try_wait().unwrap().is_none());
        drop(job);
        let t = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if t.elapsed() > Duration::from_secs(5) {
                let _ = child.kill();
                panic!("process is still alive after closing the job");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn snapshot_sees_current_process() {
        let me = std::process::id();
        let snap = snapshot();
        assert!(snap.iter().any(|e| e.pid == me && e.exe.to_ascii_lowercase().ends_with(".exe")));
    }
}
