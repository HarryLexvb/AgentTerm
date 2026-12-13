//! Registry of sessions launched through AgentTerm. Records are verified against the operating system
//! (PID *and* process creation time) before anything is reported as running; nothing here ever terminates
//! a process. Stored in its own `registry.db` because, unlike the index, it is not rebuildable.
use crate::domain::AgentId;
use crate::error::{Error, Result, io_err};
use crate::platform::AppPaths;
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

/// Records older than this are pruned (seconds).
pub const RETENTION_SECS: i64 = 7 * 24 * 3600;
/// A launch that has not reported an agent process after this long is `Unknown`, not `Running`.
pub const START_GRACE_SECS: i64 = 30;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LaunchState {
    /// Launch requested; the agent process has not been observed yet.
    Starting,
    /// The recorded agent process exists with the recorded creation time.
    Running,
    /// A command shim (`.cmd`, `.ps1`) is alive but the real agent process could not be identified.
    LauncherRunning,
    Exited,
    /// Cannot be verified (probe denied, launch never reported back, ...).
    Unknown,
}

impl LaunchState {
    pub fn as_str(self) -> &'static str {
        match self {
            LaunchState::Starting => "starting",
            LaunchState::Running => "running",
            LaunchState::LauncherRunning => "launcher",
            LaunchState::Exited => "exited",
            LaunchState::Unknown => "unknown",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            LaunchState::Starting => "Starting",
            LaunchState::Running => "Running",
            LaunchState::LauncherRunning => "Launcher running",
            LaunchState::Exited => "Exited",
            LaunchState::Unknown => "Unknown",
        }
    }
    fn parse(s: &str) -> LaunchState {
        match s {
            "starting" => LaunchState::Starting,
            "running" => LaunchState::Running,
            "launcher" => LaunchState::LauncherRunning,
            "exited" => LaunchState::Exited,
            _ => LaunchState::Unknown,
        }
    }
}

/// What the operating system says about a PID.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Probe {
    /// Alive; `created` is the process creation time (FILETIME ticks on Windows).
    Alive {
        created: u64,
    },
    Gone,
    /// Could not be determined (access denied, unsupported platform).
    Unknown,
}

pub trait ProcessProbe {
    fn probe(&self, pid: u32) -> Probe;
}

/// The real probe: Windows `OpenProcess` + `GetProcessTimes` + `GetExitCodeProcess`. Other platforms report Unknown.
pub struct SystemProbe;

#[cfg(windows)]
mod sys {
    use std::ffi::c_void;
    unsafe extern "system" {
        pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        pub fn GetProcessTimes(h: *mut c_void, create: *mut u64, exit: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        pub fn GetExitCodeProcess(h: *mut c_void, code: *mut u32) -> i32;
        pub fn CloseHandle(h: *mut c_void) -> i32;
    }
    pub const QUERY_LIMITED: u32 = 0x1000;
    pub const STILL_ACTIVE: u32 = 259;
}

impl ProcessProbe for SystemProbe {
    #[cfg(windows)]
    fn probe(&self, pid: u32) -> Probe {
        if pid == 0 {
            return Probe::Gone;
        }
        // SAFETY: plain Win32 calls with valid out-pointers; the handle is closed before returning.
        unsafe {
            let h = sys::OpenProcess(sys::QUERY_LIMITED, 0, pid);
            if h.is_null() {
                return match std::io::Error::last_os_error().raw_os_error() {
                    Some(87) => Probe::Gone, // ERROR_INVALID_PARAMETER: no such process
                    _ => Probe::Unknown,
                };
            }
            let (mut c, mut e, mut k, mut u) = (0u64, 0u64, 0u64, 0u64);
            let mut code = 0u32;
            let times = sys::GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u);
            let exit = sys::GetExitCodeProcess(h, &mut code);
            sys::CloseHandle(h);
            if times == 0 || exit == 0 {
                Probe::Unknown
            } else if code != sys::STILL_ACTIVE {
                Probe::Gone
            } else {
                Probe::Alive { created: c }
            }
        }
    }
    #[cfg(not(windows))]
    fn probe(&self, _pid: u32) -> Probe {
        Probe::Unknown
    }
}

/// Processes below `root` (children, grandchildren, ...), as `(pid, lowercase image name)`. Empty off Windows or on error.
#[cfg(windows)]
pub fn descendants(root: u32) -> Vec<(u32, String)> {
    use std::ffi::c_void;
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
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Process32FirstW(h: *mut c_void, e: *mut Entry) -> i32;
        fn Process32NextW(h: *mut c_void, e: *mut Entry) -> i32;
        fn CloseHandle(h: *mut c_void) -> i32;
    }
    const TH32CS_SNAPPROCESS: u32 = 2;
    let mut all: Vec<(u32, u32, String)> = Vec::new();
    // SAFETY: the snapshot handle is valid until CloseHandle; `Entry` matches PROCESSENTRY32W and `size` is set.
    unsafe {
        let h = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if h.is_null() || h as isize == -1 {
            return Vec::new();
        }
        let mut e: Entry = std::mem::zeroed();
        e.size = std::mem::size_of::<Entry>() as u32;
        let mut ok = Process32FirstW(h, &mut e);
        while ok != 0 {
            let len = e.exe.iter().position(|c| *c == 0).unwrap_or(e.exe.len());
            all.push((e.pid, e.parent, String::from_utf16_lossy(&e.exe[..len]).to_ascii_lowercase()));
            ok = Process32NextW(h, &mut e);
        }
        CloseHandle(h);
    }
    let mut out: Vec<(u32, String)> = Vec::new();
    let mut frontier = vec![root];
    while let Some(p) = frontier.pop() {
        for (pid, parent, name) in &all {
            if *parent == p && *pid != root && !out.iter().any(|(q, _)| q == pid) {
                out.push((*pid, name.clone()));
                frontier.push(*pid);
            }
        }
    }
    out
}

#[cfg(not(windows))]
pub fn descendants(_root: u32) -> Vec<(u32, String)> {
    Vec::new()
}

/// Image names that are shells or console plumbing, never the agent itself.
pub fn is_plumbing(image: &str) -> bool {
    matches!(image, "cmd.exe" | "conhost.exe" | "openconsole.exe" | "powershell.exe" | "pwsh.exe" | "timeout.exe" | "ping.exe")
}

/// True when a program path is a command shim that runs another process (`.cmd`, `.bat`, `.ps1`).
pub fn is_shim(program: &Path) -> bool {
    program.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "cmd" | "bat" | "ps1"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub launch_id: String,
    pub agent: AgentId,
    pub native_id: Option<String>,
    pub profile: Option<String>,
    pub dir: String,
    pub launched_at: i64,
    pub workspace: Option<String>,
    pub state: LaunchState,
    /// AgentTerm process that requested the launch.
    pub launcher_pid: u32,
    /// The `agentterm __run` wrapper inside the terminal tab (terminal host and `wt` are not recorded).
    pub wrapper_pid: Option<u32>,
    pub wrapper_created: Option<u64>,
    /// The process the wrapper started. For `.cmd`/`.ps1` installs this is the shim, not the agent runtime.
    pub agent_pid: Option<u32>,
    pub agent_created: Option<u64>,
    /// True while `agent_pid` is a command shim whose child agent was not identified.
    pub shim: bool,
    /// The shim process, kept after the real agent process was identified.
    pub shim_pid: Option<u32>,
    pub exited_at: Option<i64>,
    pub exit_code: Option<i32>,
    pub verified_at: Option<i64>,
}

impl Launch {
    pub fn starting(launch_id: String, agent: AgentId, dir: &Path, native_id: Option<String>, profile: Option<String>, now: i64) -> Launch {
        Launch {
            launch_id,
            agent,
            native_id,
            profile,
            dir: dir.to_string_lossy().into_owned(),
            launched_at: now,
            workspace: None,
            state: LaunchState::Starting,
            launcher_pid: std::process::id(),
            wrapper_pid: None,
            wrapper_created: None,
            agent_pid: None,
            agent_created: None,
            shim: false,
            shim_pid: None,
            exited_at: None,
            exit_code: None,
            verified_at: None,
        }
    }
}

/// Compact age for display: `45s`, `12m`, `3h`, `2d`.
pub fn fmt_age(secs: i64) -> String {
    let s = secs.max(0);
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m", s / 60),
        3600..=86399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

pub fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// 16 hex characters, unique per launch (process id, clock and a per-process random seed).
pub fn new_launch_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u32(std::process::id());
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    format!("{:016x}", h.finish())
}

/// Launch ids reach the wrapper on a command line, so only the exact generated shape is accepted.
pub fn valid_launch_id(s: &str) -> bool {
    (8..=32).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Pure state decision from recorded identity and a fresh probe. Never reports Running without a verified match.
pub fn decide(l: &Launch, probe: &dyn ProcessProbe, now: i64) -> LaunchState {
    match l.state {
        LaunchState::Exited => LaunchState::Exited,
        LaunchState::Starting | LaunchState::Unknown if l.agent_pid.is_none() => {
            if now - l.launched_at <= START_GRACE_SECS {
                return LaunchState::Starting;
            }
            // The wrapper never reported an agent process: we cannot say what happened.
            match (l.wrapper_pid, l.wrapper_created) {
                (Some(p), Some(c)) if probe.probe(p) == (Probe::Alive { created: c }) => LaunchState::Starting,
                _ => LaunchState::Unknown,
            }
        }
        LaunchState::Starting | LaunchState::Running | LaunchState::LauncherRunning | LaunchState::Unknown => {
            match (l.agent_pid, l.agent_created) {
                (Some(pid), Some(created)) => match probe.probe(pid) {
                    Probe::Alive { created: c } if c == created && l.shim => LaunchState::LauncherRunning,
                    Probe::Alive { created: c } if c == created => LaunchState::Running,
                    Probe::Alive { .. } => LaunchState::Exited, // PID reused by an unrelated process
                    Probe::Gone => LaunchState::Exited,
                    Probe::Unknown => LaunchState::Unknown,
                },
                _ => LaunchState::Unknown,
            }
        }
    }
}

/// The identity a launch record must carry for the launcher to accept the wrapper behind it.
pub struct Expected<'a> {
    pub agent: AgentId,
    pub native_id: Option<&'a str>,
    pub dir: &'a str,
}

/// Outcome of one `wrapper_check`. `Registered` proves a live wrapper process with the recorded identity exists for
/// this exact entry; it does not prove which terminal tab or pane the wrapper runs in, or that it has focus.
#[derive(Debug, PartialEq, Eq)]
pub enum WrapperCheck {
    Waiting,
    Registered { pid: u32 },
    Rejected(String),
}

pub struct Registry {
    conn: Connection,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS launches (
  launch_id TEXT PRIMARY KEY, agent TEXT NOT NULL, native_id TEXT, profile TEXT, dir TEXT NOT NULL,
  launched_at INTEGER NOT NULL, workspace TEXT, state TEXT NOT NULL, launcher_pid INTEGER NOT NULL,
  wrapper_pid INTEGER, wrapper_created INTEGER, agent_pid INTEGER, agent_created INTEGER,
  exited_at INTEGER, exit_code INTEGER, verified_at INTEGER
);
CREATE INDEX IF NOT EXISTS launches_native ON launches(agent, native_id);
";

impl Registry {
    pub fn open(paths: &AppPaths) -> Result<Registry> {
        Registry::open_at(&paths.data_dir.join("registry.db"))
    }

    pub fn open_at(path: &Path) -> Result<Registry> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(io_err(format!("creating {}", d.display())))?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if v > 2 {
            return Err(Error::Invalid(format!("registry schema version {v} is newer than this AgentTerm supports")));
        }
        conn.execute_batch(SCHEMA)?;
        if v < 2 {
            // v2: command-shim awareness. One transaction so a failed upgrade leaves the v1 database intact.
            conn.execute_batch(
                "BEGIN; ALTER TABLE launches ADD COLUMN shim INTEGER NOT NULL DEFAULT 0; ALTER TABLE launches ADD COLUMN shim_pid INTEGER;
                 PRAGMA user_version = 2; COMMIT;",
            )?;
        }
        Ok(Registry { conn })
    }

    pub fn insert(&self, l: &Launch) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO launches (launch_id, agent, native_id, profile, dir, launched_at, workspace, state, launcher_pid,
               wrapper_pid, wrapper_created, agent_pid, agent_created, exited_at, exit_code, verified_at, shim, shim_pid)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
            params![
                l.launch_id,
                l.agent.as_str(),
                l.native_id,
                l.profile,
                l.dir,
                l.launched_at,
                l.workspace,
                l.state.as_str(),
                l.launcher_pid,
                l.wrapper_pid,
                l.wrapper_created.map(|v| v as i64),
                l.agent_pid,
                l.agent_created.map(|v| v as i64),
                l.exited_at,
                l.exit_code,
                l.verified_at,
                l.shim,
                l.shim_pid
            ],
        )?;
        Ok(())
    }

    pub fn delete(&self, launch_id: &str) -> Result<()> {
        self.conn.execute("DELETE FROM launches WHERE launch_id = ?1", [launch_id])?;
        Ok(())
    }

    /// Called by the wrapper once it is running inside the terminal tab. Claims the record atomically: only the first
    /// caller wins, and a missing (deleted) record is never created. `Ok(false)` means nothing was claimed.
    pub fn wrapper_started(&self, launch_id: &str, pid: u32, created: Option<u64>) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE launches SET wrapper_pid = ?2, wrapper_created = ?3 WHERE launch_id = ?1 AND wrapper_pid IS NULL",
            params![launch_id, pid, created.map(|v| v as i64)],
        )?;
        Ok(n == 1)
    }

    /// What the launcher expects behind a launch id; compared with the record the wrapper claimed.
    pub fn wrapper_check(&self, launch_id: &str, expect: &Expected, probe: &dyn ProcessProbe) -> Result<WrapperCheck> {
        let Some(l) = self.get(launch_id)? else {
            return Ok(WrapperCheck::Rejected("the launch record was removed".into()));
        };
        if l.agent != expect.agent
            || l.native_id.as_deref() != expect.native_id
            || l.dir != expect.dir
            || l.launcher_pid != std::process::id()
        {
            return Ok(WrapperCheck::Rejected("the launch record does not match the requested entry".into()));
        }
        let Some(pid) = l.wrapper_pid else { return Ok(WrapperCheck::Waiting) };
        Ok(match (l.wrapper_created, probe.probe(pid)) {
            (Some(c), Probe::Alive { created }) if c == created => WrapperCheck::Registered { pid },
            (Some(_), Probe::Alive { .. }) => {
                WrapperCheck::Rejected("the registered process id belongs to a different process (stale record)".into())
            }
            (_, Probe::Gone) => WrapperCheck::Rejected("the wrapper exited before the launch completed".into()),
            _ => WrapperCheck::Rejected("the wrapper's process identity could not be verified".into()),
        })
    }

    /// Called by the wrapper right after it spawned the agent process.
    pub fn agent_started(&self, launch_id: &str, pid: u32, created: u64) -> Result<()> {
        self.conn.execute(
            "UPDATE launches SET agent_pid = ?2, agent_created = ?3, state = 'running', verified_at = ?4 WHERE launch_id = ?1",
            params![launch_id, pid, created as i64, now_secs()],
        )?;
        Ok(())
    }

    /// The wrapper started a command shim; the real agent is not known yet.
    pub fn shim_started(&self, launch_id: &str, pid: u32, created: u64) -> Result<()> {
        self.conn.execute(
            "UPDATE launches SET agent_pid = ?2, agent_created = ?3, shim = 1, shim_pid = ?2, state = 'launcher', verified_at = ?4 WHERE launch_id = ?1",
            params![launch_id, pid, created as i64, now_secs()],
        )?;
        Ok(())
    }

    /// The real agent process below a shim was identified.
    pub fn agent_resolved(&self, launch_id: &str, pid: u32, created: u64) -> Result<()> {
        self.conn.execute(
            "UPDATE launches SET agent_pid = ?2, agent_created = ?3, shim = 0, state = 'running', verified_at = ?4 WHERE launch_id = ?1",
            params![launch_id, pid, created as i64, now_secs()],
        )?;
        Ok(())
    }

    pub fn agent_exited(&self, launch_id: &str, code: Option<i32>) -> Result<()> {
        self.conn.execute(
            "UPDATE launches SET state = 'exited', exited_at = ?2, exit_code = ?3 WHERE launch_id = ?1",
            params![launch_id, now_secs(), code],
        )?;
        Ok(())
    }

    pub fn list(&self) -> Result<Vec<Launch>> {
        self.select("ORDER BY launched_at DESC LIMIT 500", [])
    }

    fn select(&self, tail: &str, args: impl rusqlite::Params) -> Result<Vec<Launch>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT launch_id, agent, native_id, profile, dir, launched_at, workspace, state, launcher_pid, wrapper_pid, wrapper_created,
                    agent_pid, agent_created, exited_at, exit_code, verified_at, shim, shim_pid FROM launches {tail}"
        ))?;
        let rows = st.query_map(args, |r| {
            Ok(Launch {
                launch_id: r.get(0)?,
                agent: AgentId::parse(&r.get::<_, String>(1)?).unwrap_or_else(AgentId::unknown),
                native_id: r.get(2)?,
                profile: r.get(3)?,
                dir: r.get(4)?,
                launched_at: r.get(5)?,
                workspace: r.get(6)?,
                state: LaunchState::parse(&r.get::<_, String>(7)?),
                launcher_pid: r.get(8)?,
                wrapper_pid: r.get(9)?,
                wrapper_created: r.get::<_, Option<i64>>(10)?.map(|v| v as u64),
                agent_pid: r.get(11)?,
                agent_created: r.get::<_, Option<i64>>(12)?.map(|v| v as u64),
                exited_at: r.get(13)?,
                exit_code: r.get(14)?,
                verified_at: r.get(15)?,
                shim: r.get(16)?,
                shim_pid: r.get(17)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Re-verifies every non-exited record against the OS, persists changes and prunes old records.
    pub fn evaluate(&self, probe: &dyn ProcessProbe, now: i64) -> Result<Vec<Launch>> {
        self.conn.execute("DELETE FROM launches WHERE launched_at < ?1", [now - RETENTION_SECS])?;
        let mut out = self.list()?;
        for l in out.iter_mut().filter(|l| l.state != LaunchState::Exited) {
            let s = decide(l, probe, now);
            if s != l.state {
                l.state = s;
                if s == LaunchState::Exited {
                    l.exited_at.get_or_insert(now);
                }
                self.conn.execute(
                    "UPDATE launches SET state = ?2, exited_at = COALESCE(exited_at, ?3), verified_at = ?4 WHERE launch_id = ?1",
                    params![l.launch_id, s.as_str(), l.exited_at, now],
                )?;
            }
            l.verified_at = Some(now);
        }
        Ok(out)
    }

    /// Verified live launches (Starting or Running) of one native session, for the duplicate-launch warning.
    pub fn live_for_session(&self, probe: &dyn ProcessProbe, agent: AgentId, native_id: &str, now: i64) -> Result<Vec<Launch>> {
        Ok(self
            .evaluate(probe, now)?
            .into_iter()
            .filter(|l| l.agent == agent && l.native_id.as_deref() == Some(native_id))
            .filter(|l| matches!(l.state, LaunchState::Running | LaunchState::LauncherRunning | LaunchState::Starting))
            .collect())
    }

    pub fn get(&self, launch_id: &str) -> Result<Option<Launch>> {
        Ok(self.select("WHERE launch_id = ?1", [launch_id])?.into_iter().next())
    }

    pub fn count(&self) -> Result<usize> {
        Ok(self.conn.query_row("SELECT COUNT(*) FROM launches", [], |r| r.get::<_, i64>(0)).optional()?.unwrap_or(0) as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Fake(HashMap<u32, Probe>);
    impl ProcessProbe for Fake {
        fn probe(&self, pid: u32) -> Probe {
            self.0.get(&pid).copied().unwrap_or(Probe::Gone)
        }
    }

    fn running(pid: u32, created: u64) -> Launch {
        let mut l = Launch::starting("0123456789abcdef".into(), AgentId::CLAUDE, Path::new(r"C:\p"), Some("sid".into()), None, 1000);
        l.agent_pid = Some(pid);
        l.agent_created = Some(created);
        l.state = LaunchState::Running;
        l
    }

    #[test]
    fn running_requires_matching_creation_time() {
        let l = running(42, 111);
        assert_eq!(decide(&l, &Fake([(42, Probe::Alive { created: 111 })].into()), 2000), LaunchState::Running);
        assert_eq!(decide(&l, &Fake([(42, Probe::Alive { created: 999 })].into()), 2000), LaunchState::Exited, "reused PID");
        assert_eq!(decide(&l, &Fake(HashMap::new()), 2000), LaunchState::Exited);
        assert_eq!(decide(&l, &Fake([(42, Probe::Unknown)].into()), 2000), LaunchState::Unknown);
    }

    #[test]
    fn starting_is_not_running_and_times_out_to_unknown() {
        let l = Launch::starting("0123456789abcdef".into(), AgentId::CODEX, Path::new(r"C:\p"), None, None, 1000);
        assert_eq!(decide(&l, &Fake(HashMap::new()), 1000 + START_GRACE_SECS), LaunchState::Starting);
        assert_eq!(decide(&l, &Fake(HashMap::new()), 1000 + START_GRACE_SECS + 1), LaunchState::Unknown);
        let mut w = l.clone();
        (w.wrapper_pid, w.wrapper_created) = (Some(7), Some(5));
        let alive = Fake([(7, Probe::Alive { created: 5 })].into());
        assert_eq!(decide(&w, &alive, 5000), LaunchState::Starting, "wrapper alive: still waiting for the agent");
    }

    #[test]
    fn shim_is_never_reported_as_the_agent() {
        let mut l = running(42, 111);
        l.shim = true;
        let alive = Fake([(42, Probe::Alive { created: 111 })].into());
        assert_eq!(decide(&l, &alive, 2000), LaunchState::LauncherRunning);
        assert_eq!(decide(&l, &Fake(HashMap::new()), 2000), LaunchState::Exited);
        assert!(is_shim(Path::new("C:/x/codex.CMD")) && is_shim(Path::new("a.ps1")) && !is_shim(Path::new("codex.exe")));
        assert!(is_plumbing("cmd.exe") && !is_plumbing("node.exe"));
    }

    #[test]
    fn v1_registry_is_migrated_in_place_keeping_records() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("registry.db");
        {
            let c = Connection::open(&p).unwrap();
            c.execute_batch(SCHEMA).unwrap();
            c.execute_batch("PRAGMA user_version = 1;").unwrap();
            c.execute(
                "INSERT INTO launches (launch_id, agent, dir, launched_at, state, launcher_pid, agent_pid, agent_created) VALUES ('0123456789abcdef','codex','C:/p',5,'running',9,42,111)",
                [],
            )
            .unwrap();
        }
        let r = Registry::open_at(&p).unwrap();
        let l = r.get("0123456789abcdef").unwrap().unwrap();
        assert_eq!((l.agent_pid, l.shim, l.shim_pid), (Some(42), false, None));
        drop(r);
        assert!(Registry::open_at(&p).is_ok(), "reopening an upgraded database is idempotent");
        let c = Connection::open(&p).unwrap();
        assert_eq!(c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    }

    #[test]
    fn exited_is_final_and_ids_are_validated() {
        let mut l = running(1, 1);
        l.state = LaunchState::Exited;
        assert_eq!(decide(&l, &Fake([(1, Probe::Alive { created: 1 })].into()), 1), LaunchState::Exited);
        assert!(valid_launch_id(&new_launch_id()));
        for bad in ["", "xyz", "../../etc", "0123456789ABCDEF", "abc", &"a".repeat(33), "ab cdef12", "abcdef12;calc"] {
            assert!(!valid_launch_id(bad), "{bad}");
        }
        assert_ne!(new_launch_id(), new_launch_id());
    }

    #[test]
    fn registry_round_trip_evaluate_and_prune() {
        let d = tempfile::tempdir().unwrap();
        let r = Registry::open_at(&d.path().join("registry.db")).unwrap();
        let now = 10_000_000;
        let mut l = running(42, 111);
        l.launched_at = now - 10;
        r.insert(&l).unwrap();
        let mut old = running(43, 1);
        old.launch_id = "fedcba9876543210".into();
        old.launched_at = now - RETENTION_SECS - 5;
        r.insert(&old).unwrap();
        let probe = Fake([(42, Probe::Alive { created: 111 })].into());
        let out = r.evaluate(&probe, now).unwrap();
        assert_eq!(out.len(), 1, "stale record pruned");
        assert_eq!(out[0].state, LaunchState::Running);
        assert_eq!(r.live_for_session(&probe, AgentId::CLAUDE, "sid", now).unwrap().len(), 1);
        assert!(r.live_for_session(&probe, AgentId::CODEX, "sid", now).unwrap().is_empty());
        let out = r.evaluate(&Fake(HashMap::new()), now + 5).unwrap();
        assert_eq!(out[0].state, LaunchState::Exited);
        assert!(r.live_for_session(&Fake(HashMap::new()), AgentId::CLAUDE, "sid", now + 6).unwrap().is_empty());
    }

    #[test]
    fn wrapper_reports_drive_state() {
        let d = tempfile::tempdir().unwrap();
        let r = Registry::open_at(&d.path().join("registry.db")).unwrap();
        let l = Launch::starting("0123456789abcdef".into(), AgentId::CODEX, Path::new(r"C:\p"), None, None, now_secs());
        r.insert(&l).unwrap();
        r.wrapper_started(&l.launch_id, 5, Some(9)).unwrap();
        r.agent_started(&l.launch_id, 6, 10).unwrap();
        assert_eq!(r.get(&l.launch_id).unwrap().unwrap().state, LaunchState::Running);
        r.agent_exited(&l.launch_id, Some(3)).unwrap();
        let g = r.get(&l.launch_id).unwrap().unwrap();
        assert_eq!((g.state, g.exit_code), (LaunchState::Exited, Some(3)));
    }

    #[test]
    fn wrapper_registration_is_claimed_once_and_never_creates_a_record() {
        let d = tempfile::tempdir().unwrap();
        let r = Registry::open_at(&d.path().join("registry.db")).unwrap();
        let l = Launch::starting("0123456789abcdef".into(), AgentId::CODEX, Path::new(r"C:\p"), None, None, now_secs());
        r.insert(&l).unwrap();
        assert!(r.wrapper_started(&l.launch_id, 5, Some(9)).unwrap());
        assert!(!r.wrapper_started(&l.launch_id, 6, Some(10)).unwrap(), "a second process cannot overwrite the first claim");
        assert_eq!(r.get(&l.launch_id).unwrap().unwrap().wrapper_pid, Some(5));
        assert!(!r.wrapper_started("fedcba9876543210", 5, Some(9)).unwrap());
        assert!(r.get("fedcba9876543210").unwrap().is_none(), "no record is invented for an unknown id");
    }

    #[test]
    fn the_wrapper_check_accepts_only_the_expected_entry_with_a_live_matching_process() {
        let d = tempfile::tempdir().unwrap();
        let r = Registry::open_at(&d.path().join("registry.db")).unwrap();
        let l = Launch::starting("0123456789abcdef".into(), AgentId::CODEX, Path::new(r"C:\p"), Some("sid".into()), None, now_secs());
        r.insert(&l).unwrap();
        let want = Expected { agent: AgentId::CODEX, native_id: Some("sid"), dir: r"C:\p" };
        let alive = Fake(HashMap::from([(5, Probe::Alive { created: 9 })]));
        assert_eq!(r.wrapper_check(&l.launch_id, &want, &alive).unwrap(), WrapperCheck::Waiting);
        r.wrapper_started(&l.launch_id, 5, Some(9)).unwrap();
        assert_eq!(r.wrapper_check(&l.launch_id, &want, &alive).unwrap(), WrapperCheck::Registered { pid: 5 });
        let rejected = |w: &Expected, p: &Fake| matches!(r.wrapper_check(&l.launch_id, w, p).unwrap(), WrapperCheck::Rejected(_));
        // Entry identity: another agent, session or directory is never accepted.
        assert!(rejected(&Expected { agent: AgentId::CLAUDE, ..want }, &alive));
        assert!(rejected(&Expected { native_id: Some("other"), ..want }, &alive));
        assert!(rejected(&Expected { native_id: None, ..want }, &alive));
        assert!(rejected(&Expected { dir: r"C:\q", ..want }, &alive));
        // Process identity: reused pid (different creation time), exited process, or unknown state.
        assert!(rejected(&want, &Fake(HashMap::from([(5, Probe::Alive { created: 99 })]))));
        assert!(rejected(&want, &Fake(HashMap::from([(5, Probe::Gone)]))));
        assert!(rejected(&want, &Fake(HashMap::new())), "an unknown process is not accepted");
        // A removed record (for example after a failed spawn) is never accepted.
        r.delete(&l.launch_id).unwrap();
        assert!(rejected(&want, &alive));
    }

    #[test]
    fn a_record_created_by_another_launcher_is_not_ours_to_confirm() {
        let d = tempfile::tempdir().unwrap();
        let r = Registry::open_at(&d.path().join("registry.db")).unwrap();
        let mut l = Launch::starting("0123456789abcdef".into(), AgentId::CODEX, Path::new(r"C:\p"), None, None, now_secs());
        l.launcher_pid = std::process::id().wrapping_add(1);
        l.wrapper_pid = Some(5);
        l.wrapper_created = Some(9);
        r.insert(&l).unwrap();
        let want = Expected { agent: AgentId::CODEX, native_id: None, dir: r"C:\p" };
        let alive = Fake(HashMap::from([(5, Probe::Alive { created: 9 })]));
        assert!(matches!(r.wrapper_check(&l.launch_id, &want, &alive).unwrap(), WrapperCheck::Rejected(_)));
    }

    #[test]
    fn system_probe_sees_this_process_and_a_dead_pid() {
        if !cfg!(windows) {
            return;
        }
        let me = SystemProbe.probe(std::process::id());
        assert!(matches!(me, Probe::Alive { created } if created > 0), "{me:?}");
        let mut child = std::process::Command::new("cmd").args(["/C", "exit 0"]).spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert!(matches!(SystemProbe.probe(pid), Probe::Gone | Probe::Unknown));
    }
}
