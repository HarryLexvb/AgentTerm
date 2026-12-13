//! Conservative detection of running agent processes for deletion safety.
//!
//! Only executable file names are listed (never command lines, arguments or environments), nothing is persisted and
//! no process is ever signalled or terminated. A running process of an agent, or an ambiguous generic runtime such
//! as `node`, means conversation activity cannot be ruled out.
use crate::agents::AgentAdapter;

/// Lists the executable names of running processes (`None` = the list could not be obtained).
pub trait ProcessLister {
    fn exe_names(&self) -> Option<Vec<String>>;
}

pub struct SystemLister;

/// Debug builds only: `AGENTTERM_TEST_PROCESSES=a.exe,b.exe` replaces the real process list so integration tests do not
/// depend on what runs on the developer's machine. Release builds always read the real list.
#[cfg(debug_assertions)]
fn injected() -> Option<Vec<String>> {
    std::env::var("AGENTTERM_TEST_PROCESSES").ok().map(|v| v.split(',').filter(|s| !s.is_empty()).map(|s| s.to_lowercase()).collect())
}
#[cfg(not(debug_assertions))]
fn injected() -> Option<Vec<String>> {
    None
}

#[cfg(windows)]
impl ProcessLister for SystemLister {
    fn exe_names(&self) -> Option<Vec<String>> {
        if let Some(v) = injected() {
            return Some(v);
        }
        #[repr(C)]
        struct Entry {
            size: u32,
            usage: u32,
            pid: u32,
            heap: usize,
            module: u32,
            threads: u32,
            parent: u32,
            pri: i32,
            flags: u32,
            exe: [u16; 260],
        }
        unsafe extern "system" {
            fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut std::ffi::c_void;
            fn Process32FirstW(h: *mut std::ffi::c_void, e: *mut Entry) -> i32;
            fn Process32NextW(h: *mut std::ffi::c_void, e: *mut Entry) -> i32;
            fn CloseHandle(h: *mut std::ffi::c_void) -> i32;
        }
        const SNAP_PROCESS: u32 = 2;
        unsafe {
            let h = CreateToolhelp32Snapshot(SNAP_PROCESS, 0);
            if h.is_null() || h as isize == -1 {
                return None;
            }
            let mut e: Entry = std::mem::zeroed();
            e.size = std::mem::size_of::<Entry>() as u32;
            let mut out = Vec::new();
            let mut ok = Process32FirstW(h, &mut e);
            while ok != 0 && out.len() < 20_000 {
                let n = e.exe.iter().position(|c| *c == 0).unwrap_or(e.exe.len());
                out.push(String::from_utf16_lossy(&e.exe[..n]).to_lowercase());
                ok = Process32NextW(h, &mut e);
            }
            CloseHandle(h);
            Some(out)
        }
    }
}

#[cfg(not(windows))]
impl ProcessLister for SystemLister {
    fn exe_names(&self) -> Option<Vec<String>> {
        injected()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    /// No process of the agent and no ambiguous host runtime was found.
    Idle,
    /// This many of the agent's own processes are running; their conversations cannot be told apart.
    Detected(usize),
    /// Cannot tell: the process list is unavailable, the adapter declares no process names, or a generic host runtime runs.
    Uncertain,
}

/// Activity of `adapter`'s agent given the running executable names.
pub fn assess(adapter: &dyn AgentAdapter, names: Option<&[String]>) -> Activity {
    let Some(names) = names else { return Activity::Uncertain };
    let base = |n: &str| n.to_lowercase().trim_end_matches(".exe").to_string();
    let own: Vec<String> = adapter.process_names().iter().map(|n| base(&n.to_lowercase())).collect();
    if own.is_empty() {
        return Activity::Uncertain;
    }
    let n = names.iter().filter(|x| own.contains(&base(x))).count();
    if n > 0 {
        return Activity::Detected(n);
    }
    let hosts: Vec<String> = adapter.host_runtimes().iter().map(|n| base(&n.to_lowercase())).collect();
    if names.iter().any(|x| hosts.contains(&base(x))) { Activity::Uncertain } else { Activity::Idle }
}
