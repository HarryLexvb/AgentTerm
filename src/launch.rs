//! Process launching. Agents run as independent processes in their own terminal
//! tab/pane/window; AgentTerm never owns or terminates them.
use crate::agents::{AgentAdapter, ResumeRequest};
use crate::domain::{AgentId, LaunchSpec};
use crate::error::{Error, Result};
use crate::platform::find_executable;
use crate::workspaces::Layout;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

/// One agent invocation, expressed as plain data that `agentterm __run` re-resolves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentCall {
    pub agent: AgentId,
    pub dir: PathBuf,
    pub session: Option<String>,
    pub profile: Option<String>,
    /// Registry id assigned by `launch_calls`; passed to the wrapper so it can report its process identity.
    pub launch_id: Option<String>,
}

impl AgentCall {
    /// Arguments for the internal `__run` subcommand (single tokens, no shell involved).
    pub fn run_args(&self) -> Vec<OsString> {
        let mut v: Vec<OsString> = vec!["__run".into(), format!("--agent={}", self.agent.as_str()).into()];
        let mut dir = OsString::from("--dir=");
        dir.push(&self.dir);
        v.push(dir);
        if let Some(s) = &self.session {
            v.push(format!("--session={s}").into());
        }
        if let Some(p) = &self.profile {
            v.push(format!("--profile={p}").into());
        }
        if let Some(id) = &self.launch_id {
            v.push(format!("--launch-id={id}").into());
        }
        v
    }
}

/// Builds the launch spec for a call using the installed adapter.
pub fn resolve_call(adapters: &[Box<dyn AgentAdapter>], call: &AgentCall) -> Result<LaunchSpec> {
    let cap = if call.session.is_some() { crate::agents::Capability::ResumeSession } else { crate::agents::Capability::NewSession };
    let adapter = crate::agents::require_capability(adapters, call.agent, cap)?;
    if !adapter.launch_enabled() {
        return Err(Error::Invalid(format!("{} is disabled in AgentTerm (Agents view: press e to enable it)", call.agent.label())));
    }
    let profile = call
        .profile
        .as_ref()
        .map(|id| {
            adapter.discover_profiles().into_iter().find(|p| &p.id == id).ok_or_else(|| Error::Invalid(format!("unknown profile '{id}'")))
        })
        .transpose()?;
    match &call.session {
        Some(id) => adapter.create_resume_launch_spec(&ResumeRequest { native_id: id.clone(), profile, cwd: Some(call.dir.clone()) }),
        None => adapter.create_new_session_launch_spec(&call.dir, profile.as_ref()),
    }
}

/// Runs a spec attached to the current console and waits (used inside the new tab/pane).
pub fn run_attached(spec: &LaunchSpec) -> Result<i32> {
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args);
    if let Some(d) = &spec.cwd {
        cmd.current_dir(d);
    }
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    let status = cmd.status().map_err(|e| Error::Launch(format!("{}: {e}", spec.program.display())))?;
    Ok(status.code().unwrap_or(1))
}

/// Like `run_attached`, but reports the wrapper and agent process identities to the registry (best effort:
/// a registry failure never prevents or alters the launch).
pub fn run_tracked(spec: &LaunchSpec, launch_id: Option<&str>, paths: &crate::platform::AppPaths) -> Result<i32> {
    use crate::registry::{Probe, ProcessProbe, Registry, SystemProbe};
    let Some(id) = launch_id.filter(|i| crate::registry::valid_launch_id(i)) else {
        return run_attached(spec);
    };
    let reg = Registry::open(paths).ok();
    let created = |pid| match SystemProbe.probe(pid) {
        Probe::Alive { created } => Some(created),
        _ => None,
    };
    if let Some(r) = &reg {
        let _ = r.wrapper_started(id, std::process::id(), created(std::process::id()));
    }
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args);
    if let Some(d) = &spec.cwd {
        cmd.current_dir(d);
    }
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|e| Error::Launch(format!("{}: {e}", spec.program.display())))?;
    let shim = crate::registry::is_shim(&spec.program);
    if let (Some(r), Some(c)) = (&reg, created(child.id())) {
        let _ = if shim { r.shim_started(id, child.id(), c) } else { r.agent_started(id, child.id(), c) };
    }
    if shim && let Some(r) = &reg {
        // A command shim is not the agent. Look (briefly) for the real process below it; if none appears the
        // registry keeps reporting "Launcher running" rather than claiming the agent runs.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        'find: while std::time::Instant::now() < deadline {
            if child.try_wait().ok().flatten().is_some() {
                break;
            }
            for (pid, name) in crate::registry::descendants(child.id()) {
                if !crate::registry::is_plumbing(&name)
                    && let Some(c) = created(pid)
                {
                    let _ = r.agent_resolved(id, pid, c);
                    break 'find;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
    let status = child.wait().map_err(|e| Error::Launch(format!("waiting for {}: {e}", spec.program.display())))?;
    if let Some(r) = &reg {
        let _ = r.agent_exited(id, status.code());
    }
    Ok(status.code().unwrap_or(1))
}

pub fn wt_path() -> Option<PathBuf> {
    find_executable("wt")
}

/// `wt` treats `;` as a command separator; a literal one must be written `\;`.
fn wt_escape(s: &OsString) -> OsString {
    let t = s.to_string_lossy();
    if t.contains(';') { OsString::from(t.replace(';', r"\;")) } else { s.clone() }
}

fn dir_arg(dir: &Path) -> OsString {
    // A trailing backslash would escape the closing quote in Windows command lines.
    let s = dir.as_os_str().to_string_lossy();
    let trimmed = s.trim_end_matches(['\\', '/']);
    if trimmed.len() == 2 && trimmed.ends_with(':') {
        OsString::from(format!("{trimmed}\\\\"))
    } else {
        OsString::from(trimmed.to_string())
    }
}

/// Windows Terminal arguments: first call opens a tab, further calls split it side by side.
pub fn wt_arguments(self_exe: &Path, calls: &[AgentCall], reuse_window: bool) -> Vec<OsString> {
    wt_arguments_with(self_exe, calls, reuse_window, Layout::Side)
}

pub fn wt_arguments_with(self_exe: &Path, calls: &[AgentCall], reuse_window: bool, layout: Layout) -> Vec<OsString> {
    let target = if reuse_window { Some("0".to_string()) } else { None };
    // One command line: exact for one or two calls (three or more are several steps, see `wt_plan`).
    pane_steps(self_exe, calls, target.as_deref(), layout, 50).into_iter().next().map(|s| s.args).unwrap_or_default()
}

/// Which Windows Terminal window hosts AgentTerm, i.e. where the tab destination opens tabs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostWindow {
    /// AgentTerm was started in a window with this stable name (`--host-window`, set by the installer shortcut): exact.
    Named(String),
    /// Started in an unnamed window that is verifiably the foreground window, so `-w 0` (most recently used) is this one.
    Current,
    /// Not inside Windows Terminal: there is no host window to join.
    NotInTerminal,
    /// Inside Windows Terminal but the host cannot be established; `-w 0` might hit another window, so nothing is launched.
    Unverified(String),
}

static HOST_NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Records the `--host-window` name given on the command line (ignored unless it is a plain identifier).
pub fn set_host_name(name: &str) {
    let ok = !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        let _ = HOST_NAME.set(name.to_string());
    }
}

#[cfg(windows)]
fn host_is_foreground() -> bool {
    unsafe extern "system" {
        fn GetConsoleWindow() -> isize;
        fn GetWindow(h: isize, cmd: u32) -> isize;
        fn GetForegroundWindow() -> isize;
    }
    const GW_OWNER: u32 = 4;
    // Under ConPTY the pseudo-console window is owned by the Windows Terminal window that hosts it.
    unsafe {
        let host = GetWindow(GetConsoleWindow(), GW_OWNER);
        host != 0 && host == GetForegroundWindow()
    }
}
#[cfg(not(windows))]
fn host_is_foreground() -> bool {
    false
}

pub fn detect_host() -> HostWindow {
    if let Some(n) = HOST_NAME.get() {
        return HostWindow::Named(n.clone());
    }
    if std::env::var_os("WT_SESSION").is_none() {
        return HostWindow::NotInTerminal;
    }
    if host_is_foreground() {
        HostWindow::Current
    } else {
        HostWindow::Unverified(
            "AgentTerm cannot tell which Windows Terminal window it is in (it is not the active window). Start it with the AgentTerm shortcut or `wt -w <name> new-tab -- agentterm --host-window <name>`, or set [terminal] destination = \"window\"."
                .into(),
        )
    }
}

/// Where the launched agents appear.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Destination {
    /// A new tab in the current Windows Terminal window (when AgentTerm runs inside one; otherwise Windows Terminal decides).
    #[default]
    Tab,
    /// A new dedicated window with a collision-resistant name.
    Window,
}

/// How a two-agent launch is arranged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Arrangement {
    /// One tab, split into panes.
    #[default]
    Panes,
    /// One tab per agent.
    Tabs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaunchOptions {
    pub destination: Destination,
    pub arrangement: Arrangement,
    pub layout: Layout,
    /// Default order when exactly Codex and Claude are staged together (applied by the staging area, not the plan).
    pub codex_first: bool,
    /// Share of the space for the first pane, 20-80.
    pub first_pane_percent: u8,
    /// Permit three or more split panes in the host window (see `split_problem`).
    pub host_splits: bool,
}

impl Default for LaunchOptions {
    fn default() -> Self {
        LaunchOptions {
            destination: Destination::Tab,
            arrangement: Arrangement::Panes,
            layout: Layout::Side,
            codex_first: true,
            first_pane_percent: 50,
            host_splits: false,
        }
    }
}

impl LaunchOptions {
    /// Options from the validated `[terminal]` section; `layout` comes from the workspace (or its default).
    pub fn from_config(t: &crate::config::TerminalConfig, layout: Layout) -> LaunchOptions {
        LaunchOptions {
            destination: if t.destination == "window" { Destination::Window } else { Destination::Tab },
            arrangement: if t.arrangement == "tabs" { Arrangement::Tabs } else { Arrangement::Panes },
            layout,
            codex_first: t.pane_order != "claude-first",
            first_pane_percent: t.split_percent.clamp(20, 80),
            host_splits: t.host_splits,
        }
    }
}

/// A window name no existing window uses (`-w <name>` creates the window when it does not exist).
fn new_window_name() -> String {
    format!("agentterm-{}", crate::registry::new_launch_id())
}

/// Semantic tab colors (Codex: cyan, Claude Code: orange).
fn tab_color(agent: AgentId) -> &'static str {
    match agent.color() {
        crate::domain::AgentColor::Cyan => "#00B7C3",
        crate::domain::AgentColor::Orange => "#D97757",
        crate::domain::AgentColor::Neutral => "#8A8F98",
    }
}

/// Concise native tab title: agent and project folder (no control characters or `;`).
pub fn tab_title(c: &AgentCall) -> String {
    let project = c.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| c.dir.display().to_string());
    let t: String =
        format!("{} · {}", c.agent.label(), project).chars().map(|ch| if ch.is_control() || ch == ';' { ',' } else { ch }).collect();
    t.chars().take(40).collect()
}

fn call_args(args: &mut Vec<OsString>, self_exe: &Path, c: &AgentCall, color: bool) {
    if color {
        args.extend(["--tabColor".into(), tab_color(c.agent).into()]);
    }
    args.extend([
        "--title".into(),
        tab_title(c).into(),
        "--suppressApplicationTitle".into(),
        "-d".into(),
        wt_escape(&dir_arg(&c.dir)),
        "--".into(),
    ]);
    args.push(wt_escape(&self_exe.as_os_str().to_os_string()));
    args.extend(c.run_args().iter().map(wt_escape));
}

/// Most panes AgentTerm arranges in one tab (domain workspaces are unbounded; tabs and windows have no such limit).
pub const MAX_PANES: usize = 4;
/// Pane counts verified in real Windows Terminal (`tools/wtprobe_ws.ps1`): one to four. Three and four panes are built
/// one `wt` command at a time, each started only after the previous pane's process reported in (see `PlanStep`).
pub const VERIFIED_PANES: usize = 4;
const MIN_PANE_COLS: u16 = 30;
const MIN_PANE_ROWS: u16 = 8;

/// Why `n` panes cannot be arranged as `layout` in a terminal of `size` (columns, rows), with an alternative.
/// `None` means the arrangement is supported. Counts above `VERIFIED_PANES` are never offered.
pub fn pane_problem(n: usize, layout: Layout, size: Option<(u16, u16)>) -> Option<String> {
    if n > MAX_PANES.min(VERIFIED_PANES) {
        return Some(format!("{n} panes in one tab are not supported (at most {}); use separate tabs.", MAX_PANES.min(VERIFIED_PANES)));
    }
    let (cols, rows) = size?;
    let (need_c, need_r, shape) = match (n, layout) {
        (0 | 1, _) => return None,
        (4, _) => (MIN_PANE_COLS * 2, MIN_PANE_ROWS * 2, "A 2x2 grid"),
        (n, Layout::Side) => (MIN_PANE_COLS * n as u16, MIN_PANE_ROWS, if n == 2 { "Two columns" } else { "Three columns" }),
        (n, Layout::Stacked) => (MIN_PANE_COLS, MIN_PANE_ROWS * n as u16, if n == 2 { "Two rows" } else { "Three rows" }),
    };
    (cols < need_c || rows < need_r).then(|| {
        let alt = if n == 4 { "use separate tabs" } else { "try the other split direction or separate tabs" };
        format!("{shape} need about {need_c}x{need_r} characters but the window has {cols}x{rows}; enlarge the window or {alt}.")
    })
}

/// Why `n` split panes must not open in the current window, or `None`. Windows Terminal addresses windows by name but
/// has no way to address a tab or pane: every `split-pane` splits whatever pane is focused in the window's selected
/// tab. Panes of three or more are created by several commands, so a tab or pane switch in that window while they open
/// would send a later split to the wrong place (reproduced in `tools/wtprobe_ws.ps1`). A dedicated new window has one
/// tab and no other focus to disturb, and tabs never split anything, so those stay available.
pub fn split_problem(n: usize, opts: &LaunchOptions) -> Option<String> {
    (opts.arrangement == Arrangement::Panes && n >= 3 && opts.destination == Destination::Tab && !opts.host_splits).then(|| {
        format!(
            "{n} split panes in the current window can land in the wrong tab or pane if you switch tabs or panes while they open (Windows Terminal cannot target a specific one). Open them in a new window or as separate tabs; to accept the risk set [terminal] host_splits = true."
        )
    })
}

/// One `wt` command line of a launch plan and the calls (indices into the launch order) it starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanStep {
    pub calls: Vec<usize>,
    pub args: Vec<OsString>,
}

/// Why panes are built step by step. Windows Terminal moves focus to a new pane asynchronously, and `split-pane`
/// always splits the focused pane. Measured on WT 1.25: three panes in ONE command line, or in separate commands with
/// no wait between them, put the third pane next to the wrong neighbour in roughly 1 of 10 loaded launches (8 of 12
/// with no wait at all); waiting until the previous pane's process has started made 52 of 52 launches correct. So
/// pane layouts of three or more are separate command lines, and the launcher waits for each pane before the next.
/// Two panes need no wait (one split of the pane that is already focused) and stay a single command line.
///
/// Panes fill the tab in reading order: three = equal columns (or rows); four = 2x2 grid, top-left, top-right,
/// bottom-left, bottom-right. The grid is created as left, right, bottom-right, then bottom-left (via one
/// `move-focus left`, which is safe because the bottom-right pane is known to be focused by then).
fn pane_steps(self_exe: &Path, calls: &[AgentCall], window: Option<&str>, layout: Layout, first_percent: u8) -> Vec<PlanStep> {
    let n = calls.len();
    let dir = if layout == Layout::Side { "-V" } else { "-H" };
    let second = format!("{:.2}", f64::from(100 - first_percent.clamp(20, 80)) / 100.0);
    let split = |d: &str, share: &str| -> Vec<OsString> { vec!["split-pane".into(), d.into(), "-s".into(), share.into()] };
    let head = || -> Vec<OsString> { window.map(|w| vec!["-w".into(), w.into()]).unwrap_or_default() };
    let step = |idx: &[usize], pre: Vec<OsString>| -> PlanStep {
        let mut args = head();
        args.extend(pre);
        for (k, &i) in idx.iter().enumerate() {
            if k > 0 {
                args.push(";".into());
            }
            call_args(&mut args, self_exe, &calls[i], i == 0 && n == 1);
        }
        PlanStep { calls: idx.to_vec(), args }
    };
    let with = |pre: Vec<OsString>, i: usize| step(&[i], pre);
    let tab = || -> Vec<OsString> { vec!["new-tab".into()] };
    match n {
        0 => Vec::new(),
        1 => vec![with(tab(), 0)],
        2 => {
            // One command line: new tab, then one split of the pane that is already focused.
            let mut args = head();
            args.push("new-tab".into());
            call_args(&mut args, self_exe, &calls[0], false);
            args.push(";".into());
            args.extend(split(dir, &second));
            call_args(&mut args, self_exe, &calls[1], false);
            vec![PlanStep { calls: vec![0, 1], args }]
        }
        3 => vec![with(tab(), 0), with(split(dir, "0.67"), 1), with(split(dir, "0.50"), 2)],
        _ => {
            let mut back = split("-H", "0.50");
            let mut c = vec!["move-focus".into(), "left".into(), ";".into()];
            c.append(&mut back);
            vec![with(tab(), 0), with(split("-V", "0.50"), 1), with(split("-H", "0.50"), 3), with(c, 2)]
        }
    }
}

/// One `wt` command line opening each call as its own tab, in order. A single command line is processed sequentially by
/// Windows Terminal, so tab order is deterministic (separate `wt` processes raced and shuffled the order).
fn tabs_invocation(self_exe: &Path, calls: &[AgentCall], window: Option<&str>) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    if let Some(w) = window {
        args.extend(["-w".into(), w.into()]);
    }
    for (i, c) in calls.iter().enumerate() {
        if i > 0 {
            args.push(";".into());
        }
        args.push("new-tab".into());
        call_args(&mut args, self_exe, c, true);
    }
    args
}

/// Every `wt` command line needed for `calls`, in the order they must run. `host` says which window the tab
/// destination targets. The order of `calls` is the pane or tab order; nothing is reordered here (a step's `calls`
/// say which calls it starts: the 2x2 grid creates its third pane last).
pub fn wt_plan(self_exe: &Path, calls: &[AgentCall], opts: &LaunchOptions, host: &HostWindow, window_name: &str) -> Vec<PlanStep> {
    let owned: Vec<AgentCall> = calls.to_vec();
    let target = match opts.destination {
        Destination::Window => Some(window_name.to_string()),
        Destination::Tab => Some(match host {
            HostWindow::Named(n) => n.clone(),
            HostWindow::Current => "0".to_string(),
            // No host window exists (not inside Windows Terminal): a dedicated window is the only option.
            HostWindow::NotInTerminal | HostWindow::Unverified(_) => window_name.to_string(),
        }),
    };
    match opts.arrangement {
        Arrangement::Panes => pane_steps(self_exe, &owned, target.as_deref(), opts.layout, opts.first_pane_percent),
        Arrangement::Tabs => {
            vec![PlanStep { calls: (0..owned.len()).collect(), args: tabs_invocation(self_exe, &owned, target.as_deref()) }]
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Launched {
    WindowsTerminal,
    SeparateWindows,
}

/// Opens the calls in Windows Terminal (tab, with panes when several), or in
/// independent console windows when Windows Terminal is unavailable.
pub fn launch_calls(calls: &[AgentCall], paths: &crate::platform::AppPaths, workspace: Option<&str>) -> Result<Launched> {
    launch_calls_with(calls, paths, workspace, Layout::Side)
}

pub fn launch_calls_with(
    calls: &[AgentCall],
    paths: &crate::platform::AppPaths,
    workspace: Option<&str>,
    layout: Layout,
) -> Result<Launched> {
    let report = launch_with_options(calls, paths, workspace, &LaunchOptions { layout, ..LaunchOptions::default() })?;
    if report.launched.is_empty() {
        return Err(Error::Launch(report.failed.iter().map(|(a, e)| format!("{}: {e}", a.label())).collect::<Vec<_>>().join("; ")));
    }
    Ok(report.host)
}

/// Where one requested entry is in a launch. There is deliberately no "ready" state: AgentTerm can verify that the
/// terminal command ran and that the wrapper registered, but not that the agent finished starting or accepts input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryState {
    /// Not started yet.
    Pending,
    /// The Windows Terminal command that creates this entry's tab or pane was issued.
    Spawned,
    /// The wrapper in the terminal recorded itself in the registry with the expected identity (proves a live wrapper
    /// for this entry; not which pane it is in, nor that it has focus).
    Registered,
    /// Never started; the reason says why.
    Failed(String),
    /// Started, but the wrapper was not seen within the time limit. It may still come up.
    TimedOut,
    /// Never started because the launch was cancelled first.
    Cancelled,
}

impl EntryState {
    /// The entry's terminal command ran, so something may be running for it.
    pub fn started(&self) -> bool {
        matches!(self, EntryState::Spawned | EntryState::Registered | EntryState::TimedOut)
    }
}

/// Observes a launch from another thread: progress out, cancellation in. Cancellation is honored between steps and
/// while waiting for a pane; started panes are never closed.
pub trait LaunchObserver {
    fn cancelled(&self) -> bool {
        false
    }
    fn entry(&self, _index: usize, _state: &EntryState) {}
}

pub struct NoObserver;
impl LaunchObserver for NoObserver {}

/// What a launch actually did. A launcher failure (the terminal host could not be started) is reported per agent here
/// and is distinct from an agent failing after its terminal opened (that is shown in the pane and the Active view).
#[derive(Debug)]
pub struct LaunchReport {
    pub host: Launched,
    pub launched: Vec<AgentId>,
    pub failed: Vec<(AgentId, String)>,
    /// Final state of every requested entry, in request order.
    pub states: Vec<EntryState>,
    pub cancelled: bool,
}

impl LaunchReport {
    /// One user-facing sentence; names which agent launched and which failed.
    pub fn summary(&self) -> String {
        let ok: Vec<&str> = self.launched.iter().map(|a| a.label()).collect();
        let bad: Vec<String> = self.failed.iter().map(|(a, e)| format!("{} not launched ({e})", a.label())).collect();
        let unconfirmed = self.states.iter().filter(|s| **s == EntryState::TimedOut).count();
        let note = if unconfirmed > 0 {
            format!(" {unconfirmed} did not report in within the time limit; check the Active view.")
        } else {
            String::new()
        };
        let cancel = if self.cancelled { " Cancelled before the rest were opened; started sessions keep running." } else { "" };
        match (ok.is_empty(), bad.is_empty()) {
            (false, true) => format!("Launched {} (status: Starting).{note}{cancel}", ok.join(" and ")),
            (false, false) => {
                format!("Partial launch: {} launched; {}. Launched agents keep running.{note}{cancel}", ok.join(" and "), bad.join("; "))
            }
            _ if self.cancelled && bad.is_empty() => "Cancelled before anything was opened.".to_string(),
            _ => format!("{}{cancel}", bad.join("; ")),
        }
    }
}

/// The single launch pipeline: validates directories, records each call as Starting, starts the terminal host(s) and
/// reports per agent. A failure for one agent never affects an agent that already started.
pub fn launch_with_options(
    calls: &[AgentCall],
    paths: &crate::platform::AppPaths,
    workspace: Option<&str>,
    opts: &LaunchOptions,
) -> Result<LaunchReport> {
    let me = std::env::current_exe().map_err(crate::error::io_err("locating agentterm executable"))?;
    launch_with_spawner(calls, paths, workspace, opts, &me, &SystemSpawner { paths: paths.clone() }, &NoObserver)
}

/// The launch pipeline with an explicit wrapper executable and terminal starter. Production uses
/// `launch_with_options`; probes and tests substitute a harmless stand-in and a recording or real-terminal spawner.
pub fn launch_with_spawner(
    calls: &[AgentCall],
    paths: &crate::platform::AppPaths,
    workspace: Option<&str>,
    opts: &LaunchOptions,
    me: &Path,
    sp: &dyn Spawner,
    obs: &dyn LaunchObserver,
) -> Result<LaunchReport> {
    if calls.is_empty() {
        return Err(Error::Invalid("nothing to launch".into()));
    }
    for c in calls {
        if !c.dir.is_dir() {
            return Err(Error::DirectoryMissing(c.dir.clone()));
        }
    }
    if opts.arrangement == Arrangement::Panes
        && let Some(why) = pane_problem(calls.len(), opts.layout, None).or_else(|| split_problem(calls.len(), opts))
    {
        return Err(Error::Invalid(why));
    }
    // Record every launch as Starting before spawning; Running is only ever set by the wrapper itself.
    let reg = crate::registry::Registry::open(paths).ok();
    let now = crate::registry::now_secs();
    let calls: Vec<AgentCall> = calls
        .iter()
        .map(|c| {
            let mut c = c.clone();
            let id = crate::registry::new_launch_id();
            if let Some(r) = &reg {
                let mut l = crate::registry::Launch::starting(id.clone(), c.agent, &c.dir, c.session.clone(), c.profile.clone(), now);
                l.workspace = workspace.map(str::to_string);
                if r.insert(&l).is_ok() {
                    c.launch_id = Some(id);
                }
            }
            c
        })
        .collect();
    let report = spawn_plan(me, &calls, opts, sp, obs);
    if let Some(r) = &reg {
        // Entries that never started leave no record behind; started ones (even unconfirmed) keep theirs.
        for (c, st) in calls.iter().zip(&report.states) {
            if matches!(st, EntryState::Failed(_) | EntryState::Cancelled | EntryState::Pending)
                && let Some(id) = &c.launch_id
            {
                let _ = r.delete(id);
            }
        }
    }
    Ok(report)
}

/// Starts terminal hosts; a trait so tests can substitute stand-ins and inject failures.
pub trait Spawner {
    fn windows_terminal(&self) -> Option<PathBuf>;
    fn host_window(&self) -> HostWindow;
    fn spawn_wt(&self, wt: &Path, args: &[OsString]) -> std::io::Result<()>;
    fn spawn_console(&self, me: &Path, call: &AgentCall) -> std::io::Result<()>;
    /// Blocks (bounded) until the wrapper started for `call` has registered, so the next `split-pane` acts on a pane
    /// that exists. This paces the launch; it is NOT proof of which pane has focus.
    fn wait_started(&self, _call: &AgentCall, _cancelled: &dyn Fn() -> bool) -> WaitOutcome {
        WaitOutcome::Registered
    }
    /// Whether the wrapper registered for `call` is still the live process it was. A pane that closed meanwhile changes
    /// the layout, so a multi-pane launch stops instead of splitting a different pane.
    fn wrapper_alive(&self, _call: &AgentCall) -> bool {
        true
    }
}

/// Result of waiting for one entry's wrapper.
#[derive(Debug, PartialEq, Eq)]
pub enum WaitOutcome {
    Registered,
    TimedOut,
    Cancelled,
    /// The record or process did not match (wrong entry, stale or dead process, no launch id).
    Rejected(String),
}

/// How long a pane may take to report in before the rest of a multi-pane layout is abandoned.
pub const PANE_START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// The production terminal starter and registry handshake.
pub struct SystemSpawner {
    pub paths: crate::platform::AppPaths,
}

impl SystemSpawner {
    fn expected(call: &AgentCall) -> (String, Option<String>) {
        (call.dir.to_string_lossy().into_owned(), call.session.clone())
    }
}

impl Spawner for SystemSpawner {
    fn windows_terminal(&self) -> Option<PathBuf> {
        wt_path()
    }
    fn host_window(&self) -> HostWindow {
        detect_host()
    }
    fn spawn_wt(&self, wt: &Path, args: &[OsString]) -> std::io::Result<()> {
        Command::new(wt).args(args).spawn().map(|_| ())
    }
    /// The wrapper claims its record in the registry as its first act. The check verifies the entry identity and the
    /// wrapper's process identity (PID plus creation time); polling is confined to this bounded wait inside an explicit
    /// launch, with a short back-off, never on the render path.
    fn wait_started(&self, call: &AgentCall, cancelled: &dyn Fn() -> bool) -> WaitOutcome {
        use crate::registry::{Expected, Registry, SystemProbe, WrapperCheck};
        let Some(id) = &call.launch_id else { return WaitOutcome::Rejected("no launch record exists for this entry".into()) };
        let Ok(reg) = Registry::open(&self.paths) else { return WaitOutcome::Rejected("the launch registry could not be opened".into()) };
        let (dir, session) = Self::expected(call);
        let want = Expected { agent: call.agent, native_id: session.as_deref(), dir: &dir };
        let deadline = std::time::Instant::now() + PANE_START_TIMEOUT;
        let mut pause = std::time::Duration::from_millis(15);
        loop {
            match reg.wrapper_check(id, &want, &SystemProbe) {
                Ok(WrapperCheck::Registered { .. }) => return WaitOutcome::Registered,
                Ok(WrapperCheck::Rejected(why)) => return WaitOutcome::Rejected(why),
                Ok(WrapperCheck::Waiting) => {}
                Err(e) => return WaitOutcome::Rejected(e.to_string()),
            }
            if cancelled() {
                return WaitOutcome::Cancelled;
            }
            if std::time::Instant::now() >= deadline {
                return WaitOutcome::TimedOut;
            }
            std::thread::sleep(pause);
            pause = (pause * 2).min(std::time::Duration::from_millis(100));
        }
    }
    fn wrapper_alive(&self, call: &AgentCall) -> bool {
        use crate::registry::{Expected, Registry, SystemProbe, WrapperCheck};
        let (Some(id), Ok(reg)) = (&call.launch_id, Registry::open(&self.paths)) else { return false };
        let (dir, session) = Self::expected(call);
        let want = Expected { agent: call.agent, native_id: session.as_deref(), dir: &dir };
        matches!(reg.wrapper_check(id, &want, &SystemProbe), Ok(WrapperCheck::Registered { .. }))
    }
    #[cfg(windows)]
    fn spawn_console(&self, me: &Path, call: &AgentCall) -> std::io::Result<()> {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        Command::new(me).args(call.run_args()).current_dir(&call.dir).creation_flags(CREATE_NEW_CONSOLE).spawn().map(|_| ())
    }
    #[cfg(not(windows))]
    fn spawn_console(&self, _me: &Path, _call: &AgentCall) -> std::io::Result<()> {
        Err(std::io::Error::other("no supported terminal host found (Windows Terminal is required)"))
    }
}

/// Runs a launch plan. Progress goes to `obs`; cancellation is checked before every `wt` command and while waiting.
/// A multi-pane layout stops (and says why for each unopened entry) when a pane does not report in, was closed, or the
/// launch is cancelled; started entries are never closed or touched.
pub fn spawn_plan(me: &Path, calls: &[AgentCall], opts: &LaunchOptions, sp: &dyn Spawner, obs: &dyn LaunchObserver) -> LaunchReport {
    let mut states = vec![EntryState::Pending; calls.len()];
    let set = |i: usize, st: EntryState, states: &mut Vec<EntryState>| {
        obs.entry(i, &st);
        states[i] = st;
    };
    let finish = |host: Launched, states: Vec<EntryState>, cancelled: bool| -> LaunchReport {
        let mut launched = Vec::new();
        let mut failed = Vec::new();
        for (c, st) in calls.iter().zip(&states) {
            match st {
                EntryState::Failed(why) => failed.push((c.agent, why.clone())),
                s if s.started() => launched.push(c.agent),
                _ => {}
            }
        }
        LaunchReport { host, launched, failed, states, cancelled }
    };
    let Some(wt) = sp.windows_terminal() else {
        for (i, c) in calls.iter().enumerate() {
            if obs.cancelled() {
                set(i, EntryState::Cancelled, &mut states);
                continue;
            }
            match sp.spawn_console(me, c) {
                Ok(()) => set(i, EntryState::Spawned, &mut states),
                Err(e) => set(i, EntryState::Failed(format!("could not open a console window: {e}")), &mut states),
            }
        }
        let cancelled = states.contains(&EntryState::Cancelled);
        return finish(Launched::SeparateWindows, states, cancelled);
    };
    let host = sp.host_window();
    if let (Destination::Tab, HostWindow::Unverified(why)) = (opts.destination, &host) {
        // Never guess a window: refuse instead of risking an unrelated one or a separate window.
        for i in 0..calls.len() {
            set(i, EntryState::Failed(why.clone()), &mut states);
        }
        return finish(Launched::WindowsTerminal, states, false);
    }
    let window = new_window_name();
    let plan = wt_plan(me, calls, opts, &host, &window);
    let stepwise = plan.len() > 1;
    let mut stop: Option<EntryState> = None;
    let mut cancelled = false;
    // After one entry timed out the clock has already run; later entries of the same step get a single immediate check.
    let late = std::cell::Cell::new(false);
    let wait = |i: usize| match sp.wait_started(&calls[i], &|| obs.cancelled() || late.get()) {
        WaitOutcome::Cancelled if !obs.cancelled() => WaitOutcome::TimedOut,
        other => other,
    };
    for (k, step) in plan.iter().enumerate() {
        if stop.is_none() && obs.cancelled() {
            stop = Some(EntryState::Cancelled);
            cancelled = true;
        }
        if stop.is_none() && stepwise && k > 0 {
            // The layout depends on every earlier pane still being there.
            let earlier: Vec<usize> = plan[..k].iter().flat_map(|s| s.calls.iter().copied()).collect();
            if let Some(&gone) = earlier.iter().find(|&&i| !sp.wrapper_alive(&calls[i])) {
                stop = Some(EntryState::Failed(format!(
                    "pane {} closed or exited while the layout was being built, so the remaining panes were not opened (started panes keep running)",
                    gone + 1
                )));
            }
        }
        if let Some(why) = &stop {
            for &i in &step.calls {
                set(i, why.clone(), &mut states);
            }
            continue;
        }
        match sp.spawn_wt(&wt, &step.args) {
            Ok(()) => step.calls.iter().for_each(|&i| set(i, EntryState::Spawned, &mut states)),
            Err(e) => {
                let why = EntryState::Failed(format!("could not start Windows Terminal: {e}"));
                step.calls.iter().for_each(|&i| set(i, why.clone(), &mut states));
                stop = Some(why);
                continue;
            }
        }
        // Panes of one tab are created one command at a time; the next split needs this pane to exist. Every started
        // entry is also confirmed (or reported unconfirmed) so the final state is accurate.
        late.set(false);
        for &i in &step.calls {
            match wait(i) {
                WaitOutcome::Registered => set(i, EntryState::Registered, &mut states),
                WaitOutcome::TimedOut => {
                    late.set(true);
                    set(i, EntryState::TimedOut, &mut states);
                    if stepwise {
                        stop = Some(EntryState::Failed(
                            "the previous pane did not start in time, so the remaining panes were not opened (started panes keep running)"
                                .into(),
                        ));
                    }
                }
                WaitOutcome::Cancelled => {
                    cancelled = true;
                    stop = Some(EntryState::Cancelled);
                    break;
                }
                WaitOutcome::Rejected(why) => {
                    set(i, EntryState::Failed(format!("the wrapper could not be confirmed: {why}")), &mut states);
                    if stepwise {
                        stop = Some(EntryState::Failed(format!(
                            "the previous pane could not be confirmed ({why}), so the remaining panes were not opened"
                        )));
                    }
                }
            }
        }
    }
    finish(Launched::WindowsTerminal, states, cancelled)
}

fn norm(p: &Path) -> String {
    p.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase()
}

/// Concurrent agents editing one tree can conflict.
pub fn workspace_warnings(calls: &[AgentCall]) -> Vec<String> {
    let mut w = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (i, c) in calls.iter().enumerate() {
        let k = norm(&c.dir);
        if calls[..i].iter().any(|o| norm(&o.dir) == k) && !seen.contains(&k) {
            w.push(format!("Several agents will work in {}; concurrent edits may conflict.", c.dir.display()));
            seen.push(k);
        }
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(a: AgentId, d: &str, s: Option<&str>) -> AgentCall {
        AgentCall { launch_id: None, agent: a, dir: PathBuf::from(d), session: s.map(str::to_string), profile: None }
    }

    #[test]
    fn run_args_are_single_tokens() {
        let c = call(AgentId::CLAUDE, r"C:\My Proj; rm -rf &", Some("abc-123"));
        let a = c.run_args();
        assert_eq!(a[0], "__run");
        assert_eq!(a[2].to_string_lossy(), r"--dir=C:\My Proj; rm -rf &");
        assert_eq!(a.len(), 4);
    }

    #[test]
    fn wt_arguments_split_and_escape() {
        let calls = [call(AgentId::CODEX, r"C:\a;b", None), call(AgentId::CLAUDE, r"C:\c d\", Some("id1"))];
        let a: Vec<String> =
            wt_arguments(Path::new(r"C:\x\agentterm.exe"), &calls, true).iter().map(|s| s.to_string_lossy().into_owned()).collect();
        assert_eq!(&a[..3], ["-w", "0", "new-tab"]);
        assert!(a.contains(&r"C:\a\;b".to_string()));
        assert!(a.contains(&r"--dir=C:\a\;b".to_string()));
        let sep = a.iter().position(|s| s == ";").unwrap();
        assert_eq!(a[sep + 1], "split-pane");
        assert!(a.contains(&r"C:\c d".to_string()), "trailing backslash trimmed: {a:?}");
        assert_eq!(a.iter().filter(|s| *s == ";").count(), 1);
    }

    #[test]
    fn wt_arguments_keep_unicode_spaces_and_metacharacters_as_single_tokens() {
        let dir = r"C:\Users\ñandú 日本\proj & (x) %PATH% $(calc) 'q' ^caret";
        let mut c = call(AgentId::CODEX, dir, Some("abc-123"));
        c.launch_id = Some("0123456789abcdef".into());
        let exe = r"C:\Program Files\AgentTerm\agentterm.exe";
        let a: Vec<String> = wt_arguments(Path::new(exe), &[c], false).iter().map(|s| s.to_string_lossy().into_owned()).collect();
        assert!(a.contains(&dir.to_string()), "directory is one token: {a:?}");
        assert!(a.contains(&format!("--dir={dir}")));
        assert!(a.contains(&"--launch-id=0123456789abcdef".to_string()));
        assert!(a.contains(&exe.to_string()));
        assert!(!a.iter().any(|t| t == ";"), "a single call has no wt command separator");
    }

    struct Fake {
        wt: bool,
        host: HostWindow,
        fail_nth: Option<usize>,
        calls: std::cell::RefCell<Vec<Vec<String>>>,
        /// `spawn` / `wait <dir>` in the order they happened.
        events: std::cell::RefCell<Vec<String>>,
        /// The pane for this directory never reports in.
        stuck_dir: Option<&'static str>,
        /// The pane for this directory has closed (its wrapper is no longer alive).
        dead_dir: Option<&'static str>,
    }

    impl Spawner for Fake {
        fn windows_terminal(&self) -> Option<PathBuf> {
            self.wt.then(|| PathBuf::from("wt.exe"))
        }
        fn host_window(&self) -> HostWindow {
            self.host.clone()
        }
        fn spawn_wt(&self, _wt: &Path, args: &[OsString]) -> std::io::Result<()> {
            self.events.borrow_mut().push("spawn".into());
            let mut c = self.calls.borrow_mut();
            c.push(args.iter().map(|a| a.to_string_lossy().into_owned()).collect());
            if self.fail_nth == Some(c.len() - 1) { Err(std::io::Error::other("boom")) } else { Ok(()) }
        }
        fn spawn_console(&self, _me: &Path, _call: &AgentCall) -> std::io::Result<()> {
            Ok(())
        }
        fn wait_started(&self, call: &AgentCall, _cancelled: &dyn Fn() -> bool) -> WaitOutcome {
            self.events.borrow_mut().push(format!("wait {}", call.dir.display()));
            if self.stuck_dir.is_some_and(|d| call.dir == Path::new(d)) { WaitOutcome::TimedOut } else { WaitOutcome::Registered }
        }
        fn wrapper_alive(&self, call: &AgentCall) -> bool {
            !self.dead_dir.is_some_and(|d| call.dir == Path::new(d))
        }
    }

    fn fake(fail_nth: Option<usize>, in_wt: bool) -> Fake {
        let host = if in_wt { HostWindow::Current } else { HostWindow::NotInTerminal };
        Fake { wt: true, host, fail_nth, calls: Default::default(), events: Default::default(), stuck_dir: None, dead_dir: None }
    }

    fn pair() -> [AgentCall; 2] {
        [call(AgentId::CODEX, "C:/a", None), call(AgentId::CLAUDE, "C:/b", Some("id1"))]
    }

    fn strs(v: &[OsString]) -> Vec<String> {
        v.iter().map(|s| s.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn destinations_order_split_and_arrangement_are_reflected_in_wt_arguments() {
        let me = Path::new("C:/x/agentterm.exe");
        // New window: a dedicated named window, never "-w 0".
        let o = LaunchOptions { destination: Destination::Window, ..Default::default() };
        let plan = wt_plan(me, &pair(), &o, &HostWindow::Current, "agentterm-abc");
        assert_eq!(plan.len(), 1);
        let a = strs(&plan[0].args);
        assert_eq!(&a[..3], ["-w", "agentterm-abc", "new-tab"]);
        // Claude first with a 30/70 side split: Claude opens the tab, Codex is the split pane taking 70%.
        let o = LaunchOptions { first_pane_percent: 30, ..Default::default() };
        let claude_first = [pair()[1].clone(), pair()[0].clone()];
        let a = strs(&wt_plan(me, &claude_first, &o, &HostWindow::NotInTerminal, "w")[0].args);
        assert_eq!(&a[..3], ["-w", "w", "new-tab"], "outside Windows Terminal the only host is a dedicated named window");
        let first_title = a.iter().position(|s| s == "--title").unwrap();
        assert_eq!(a[first_title + 1], "Claude · b");
        let split = a.iter().position(|s| s == "split-pane").unwrap();
        assert_eq!((a[split + 1].as_str(), a[split + 2].as_str(), a[split + 3].as_str()), ("-V", "-s", "0.70"));
        // Stacked uses -H; separate tabs produce one command line per agent and no split.
        let o = LaunchOptions { layout: Layout::Stacked, ..Default::default() };
        assert!(strs(&wt_plan(me, &pair(), &o, &HostWindow::Current, "w")[0].args).contains(&"-H".to_string()));
        let o = LaunchOptions { arrangement: Arrangement::Tabs, ..Default::default() };
        let plan = wt_plan(me, &pair(), &o, &HostWindow::Current, "w");
        assert_eq!(plan.len(), 1, "one command line keeps the tab order deterministic");
        let a = strs(&plan[0].args);
        assert_eq!(plan[0].calls.len(), 2);
        assert!(!a.contains(&"split-pane".to_string()) && a[..3] == ["-w", "0", "new-tab"]);
        assert_eq!(a.iter().filter(|t| *t == "new-tab").count(), 2);
    }

    #[test]
    fn same_window_tabs_target_the_named_host_or_the_verified_current_window() {
        let me = Path::new("C:/x/agentterm.exe");
        let one = [call(AgentId::CODEX, "C:/work/proj", None)];
        let o = LaunchOptions::default();
        let named = strs(&wt_plan(me, &one, &o, &HostWindow::Named("agentterm".into()), "w")[0].args);
        assert_eq!(&named[..3], ["-w", "agentterm", "new-tab"]);
        assert_eq!(&named[3..5], ["--tabColor", "#00B7C3"], "Codex tab is cyan");
        assert!(named.contains(&"Codex · proj".to_string()));
        let cur = strs(&wt_plan(me, &one, &o, &HostWindow::Current, "w")[0].args);
        assert_eq!(&cur[..3], ["-w", "0", "new-tab"]);
        // An explicit separate window ignores the host.
        let ow = LaunchOptions { destination: Destination::Window, ..Default::default() };
        let sep = strs(&wt_plan(me, &one, &ow, &HostWindow::Named("agentterm".into()), "agentterm-new")[0].args);
        assert_eq!(&sep[..2], ["-w", "agentterm-new"]);
        // Claude is orange; split panes carry no tab color (one tab, two agents).
        let cl = strs(&wt_plan(me, &[call(AgentId::CLAUDE, "C:/p", None)], &o, &HostWindow::Current, "w")[0].args);
        assert!(cl.contains(&"#D97757".to_string()));
        assert!(!strs(&wt_plan(me, &pair(), &o, &HostWindow::Current, "w")[0].args).contains(&"--tabColor".to_string()));
    }

    #[test]
    fn an_unidentified_host_refuses_tab_launches_but_not_explicit_windows() {
        let f = Fake { host: HostWindow::Unverified("host unknown".into()), ..fake(None, true) };
        let r = spawn_plan(Path::new("agentterm.exe"), &pair(), &LaunchOptions::default(), &f, &NoObserver);
        assert!(r.launched.is_empty() && r.failed.len() == 2 && r.failed[0].1 == "host unknown");
        assert!(f.calls.borrow().is_empty(), "nothing is started and no window is opened");
        let ow = LaunchOptions { destination: Destination::Window, ..Default::default() };
        let r = spawn_plan(Path::new("agentterm.exe"), &pair(), &ow, &f, &NoObserver);
        assert_eq!(r.launched.len(), 2);
    }

    #[test]
    fn host_names_are_plain_identifiers() {
        set_host_name("bad name;");
        assert!(HOST_NAME.get().is_none());
    }

    #[test]
    fn launcher_failures_name_every_agent_it_covered_and_the_console_fallback_is_per_agent() {
        // Tabs and panes are each one host command: it succeeds or fails as a unit and says so for every agent.
        let o = LaunchOptions { arrangement: Arrangement::Tabs, ..Default::default() };
        let r = spawn_plan(Path::new("agentterm.exe"), &pair(), &o, &fake(Some(0), true), &NoObserver);
        assert!(r.launched.is_empty() && r.failed.len() == 2);
        assert!(r.failed.iter().all(|(_, e)| e.contains("Windows Terminal")), "launcher failure is labelled as such: {:?}", r.failed);
        let s = r.summary();
        assert!(s.contains("Codex not launched") && s.contains("Claude not launched"), "{s}");
        let r = spawn_plan(Path::new("agentterm.exe"), &pair(), &o, &fake(None, true), &NoObserver);
        assert_eq!(r.launched, [AgentId::CODEX, AgentId::CLAUDE]);
        assert!(r.summary().starts_with("Launched Codex and Claude"));
        // Panes: one host command covers both agents, so it succeeds or fails as a unit and says so for both.
        let f = fake(Some(0), false);
        let r = spawn_plan(Path::new("agentterm.exe"), &pair(), &LaunchOptions::default(), &f, &NoObserver);
        assert!(r.launched.is_empty() && r.failed.len() == 2);
        // Without Windows Terminal each agent gets its own console window.
        let f = Fake { wt: false, ..fake(None, false) };
        let r = spawn_plan(Path::new("agentterm.exe"), &pair(), &LaunchOptions::default(), &f, &NoObserver);
        assert_eq!((r.host, r.launched.len(), r.failed.len()), (Launched::SeparateWindows, 2, 0));
    }

    #[test]
    fn same_directory_warns() {
        let c = [call(AgentId::CODEX, r"C:\P\", None), call(AgentId::CLAUDE, r"c:\p", None)];
        assert_eq!(workspace_warnings(&c).len(), 1);
        let d = [call(AgentId::CODEX, r"C:\P", None), call(AgentId::CLAUDE, r"C:\Q", None)];
        assert!(workspace_warnings(&d).is_empty());
    }

    /// The wt subcommands of a one-tab plan as `name flags` strings, e.g. `split-pane -V -s 0.50`.
    fn verbs(args: &[OsString]) -> Vec<String> {
        strs(args)
            .split(|t| t == ";")
            .map(|seg| {
                let cut = seg.iter().position(|t| t == "--title" || t == "--tabColor" || t == "-d").unwrap_or(seg.len());
                seg[..cut].iter().filter(|t| *t != "-w" && *t != "0").cloned().collect::<Vec<_>>().join(" ")
            })
            .collect()
    }

    fn many(n: usize) -> Vec<AgentCall> {
        let agents = [AgentId::CODEX, AgentId::CLAUDE, AgentId::CODEX, AgentId::CLAUDE];
        (0..n).map(|i| call(agents[i], &format!("C:/d{i}"), Some(&format!("id{i}")))).collect()
    }

    #[test]
    fn pane_plans_follow_the_documented_geometry_for_one_to_four_panes() {
        let me = Path::new("C:/x/agentterm.exe");
        let o = |layout| LaunchOptions { layout, ..Default::default() };
        let steps = |n, layout| -> Vec<Vec<String>> {
            wt_plan(me, &many(n), &o(layout), &HostWindow::Current, "w").iter().map(|s| verbs(&s.args)).collect()
        };
        let one = |v: &[&str]| -> Vec<Vec<String>> { v.iter().map(|s| s.split(" ; ").map(str::to_string).collect()).collect() };
        // Two panes: one command line (a single split of the focused pane needs no wait).
        assert_eq!(steps(2, Layout::Side), [["new-tab", "split-pane -V -s 0.50"]]);
        assert_eq!(steps(2, Layout::Stacked), [["new-tab", "split-pane -H -s 0.50"]]);
        // Three equal columns (or rows): one command per pane, each splitting the previous (newest) pane.
        assert_eq!(steps(3, Layout::Side), one(&["new-tab", "split-pane -V -s 0.67", "split-pane -V -s 0.50"]));
        assert_eq!(steps(3, Layout::Stacked), one(&["new-tab", "split-pane -H -s 0.67", "split-pane -H -s 0.50"]));
        // 2x2 grid: left, right, bottom-right, then bottom-left via move-focus; same for either direction.
        let grid = one(&["new-tab", "split-pane -V -s 0.50", "split-pane -H -s 0.50"]);
        let mut grid = grid;
        grid.push(vec!["move-focus left".into(), "split-pane -H -s 0.50".into()]);
        assert_eq!(steps(4, Layout::Side), grid);
        assert_eq!(steps(4, Layout::Stacked), grid);
    }

    #[test]
    fn pane_steps_start_the_calls_in_the_documented_creation_order_and_keep_each_calls_own_arguments() {
        let me = Path::new("C:/x/agentterm.exe");
        let plan = wt_plan(me, &many(4), &LaunchOptions::default(), &HostWindow::Current, "w");
        // Reading order is top-left, top-right, bottom-left, bottom-right = calls 0..3; the grid creates call 2 last.
        assert_eq!(plan.iter().map(|s| s.calls.clone()).collect::<Vec<_>>(), [[0], [1], [3], [2]]);
        for step in &plan {
            let a = strs(&step.args);
            let dirs: Vec<&String> = a.iter().filter(|t| t.starts_with("--dir=")).collect();
            assert_eq!(dirs, [&format!("--dir=C:/d{}", step.calls[0])], "{a:?}");
            assert_eq!(a[..2], ["-w", "0"], "every step targets the same window");
        }
        let three = wt_plan(me, &many(3), &LaunchOptions::default(), &HostWindow::Current, "w");
        assert_eq!(three.iter().map(|s| s.calls.clone()).collect::<Vec<_>>(), [[0], [1], [2]]);
        let two = wt_plan(me, &many(2), &LaunchOptions::default(), &HostWindow::Current, "w");
        assert_eq!(two.len(), 1);
        assert_eq!(two[0].calls, [0, 1]);
    }

    #[test]
    fn multi_pane_launches_wait_for_each_pane_before_the_next_split_but_two_panes_and_tabs_do_not() {
        let me = Path::new("agentterm.exe");
        let f = fake(None, true);
        let r = spawn_plan(me, &many(4), &LaunchOptions::default(), &f, &NoObserver);
        assert_eq!(r.launched.len(), 4);
        assert_eq!(
            *f.events.borrow(),
            ["spawn", "wait C:/d0", "spawn", "wait C:/d1", "spawn", "wait C:/d3", "spawn", "wait C:/d2"],
            "each pane is awaited before the next command; the last is confirmed too"
        );
        assert!(r.states.iter().all(|s| *s == EntryState::Registered));
        let f = fake(None, true);
        spawn_plan(me, &many(2), &LaunchOptions::default(), &f, &NoObserver);
        assert_eq!(*f.events.borrow(), ["spawn", "wait C:/d0", "wait C:/d1"], "two panes are one command, then confirmed");
        let f = fake(None, true);
        let o = LaunchOptions { arrangement: Arrangement::Tabs, ..Default::default() };
        spawn_plan(me, &many(4), &o, &f, &NoObserver);
        assert_eq!(f.events.borrow().iter().filter(|e| *e == "spawn").count(), 1, "tabs are one ordered command line");
    }

    #[test]
    fn a_pane_that_never_reports_in_stops_the_layout_and_is_reported_for_every_unopened_pane() {
        let f = Fake { stuck_dir: Some("C:/d1"), ..fake(None, true) };
        let r = spawn_plan(Path::new("agentterm.exe"), &many(4), &LaunchOptions::default(), &f, &NoObserver);
        assert_eq!(r.launched.len(), 2, "panes 0 and 1 were started and keep running");
        assert_eq!(r.failed.len(), 2);
        assert!(r.failed.iter().all(|(_, e)| e.contains("did not start in time") && e.contains("keep running")), "{:?}", r.failed);
        assert_eq!(f.calls.borrow().len(), 2, "no further wt command was issued");
        assert_eq!(r.states[..2], [EntryState::Registered, EntryState::TimedOut], "{:?}", r.states);
        assert!(r.summary().contains("did not report in"), "{}", r.summary());
        // A failed wt start also stops the rest instead of splitting a partial layout.
        let f = fake(Some(1), true);
        let r = spawn_plan(Path::new("agentterm.exe"), &many(3), &LaunchOptions::default(), &f, &NoObserver);
        assert_eq!((r.launched.len(), r.failed.len(), f.calls.borrow().len()), (1, 2, 2));
    }

    /// Records every state change and cancels once `cancel_after` entries were seen spawned.
    struct Rec {
        seen: std::cell::RefCell<Vec<(usize, EntryState)>>,
        cancel_after: Option<usize>,
    }
    impl LaunchObserver for Rec {
        fn cancelled(&self) -> bool {
            self.cancel_after.is_some_and(|n| self.seen.borrow().iter().filter(|(_, s)| *s == EntryState::Spawned).count() >= n)
        }
        fn entry(&self, i: usize, s: &EntryState) {
            self.seen.borrow_mut().push((i, s.clone()));
        }
    }

    #[test]
    fn progress_is_reported_per_entry_in_order_and_cancellation_stops_before_the_next_command() {
        let me = Path::new("agentterm.exe");
        let rec = Rec { seen: Default::default(), cancel_after: None };
        spawn_plan(me, &many(3), &LaunchOptions::default(), &fake(None, true), &rec);
        let seen = rec.seen.borrow();
        assert_eq!(seen[0], (0, EntryState::Spawned));
        assert_eq!(seen[1], (0, EntryState::Registered));
        assert_eq!(seen.last().unwrap(), &(2, EntryState::Registered));
        drop(seen);
        // Cancelled after the first command: nothing else is issued, the rest are Cancelled, the first keeps its state.
        let f = fake(None, true);
        let rec = Rec { seen: Default::default(), cancel_after: Some(1) };
        let r = spawn_plan(me, &many(4), &LaunchOptions::default(), &f, &rec);
        assert_eq!(f.calls.borrow().len(), 1, "no terminal command after the cancel");
        assert!(r.cancelled);
        assert_eq!(r.states[1..], [EntryState::Cancelled, EntryState::Cancelled, EntryState::Cancelled]);
        assert!(r.states[0].started(), "an entry that started is never undone: {:?}", r.states[0]);
        assert!(r.summary().contains("Cancelled") && r.summary().contains("keep running"), "{}", r.summary());
    }

    #[test]
    fn a_pane_that_closed_mid_launch_stops_the_layout_instead_of_splitting_a_different_pane() {
        let f = Fake { dead_dir: Some("C:/d0"), ..fake(None, true) };
        let r = spawn_plan(Path::new("agentterm.exe"), &many(3), &LaunchOptions::default(), &f, &NoObserver);
        assert_eq!(f.calls.borrow().len(), 1, "the second split was never issued");
        assert!(matches!(&r.states[1], EntryState::Failed(w) if w.contains("pane 1 closed")), "{:?}", r.states);
        assert_eq!(r.launched.len(), 1);
    }

    #[test]
    fn the_system_spawner_accepts_only_a_live_wrapper_registered_for_exactly_this_entry() {
        use crate::registry::{Probe, ProcessProbe, Registry, SystemProbe};
        if !cfg!(windows) {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let paths = crate::platform::AppPaths { config_file: d.path().join("c.toml"), data_dir: d.path().join("data") };
        let reg = Registry::open(&paths).unwrap();
        let dir = d.path().to_str().unwrap().to_string();
        let id = crate::registry::new_launch_id();
        let l =
            crate::registry::Launch::starting(id.clone(), AgentId::CODEX, d.path(), Some("sid".into()), None, crate::registry::now_secs());
        reg.insert(&l).unwrap();
        let mut c = call(AgentId::CODEX, &dir, Some("sid"));
        let sp = SystemSpawner { paths: paths.clone() };
        let never = || false;
        assert!(matches!(sp.wait_started(&c, &never), WaitOutcome::Rejected(_)), "no launch id: never confirmed");
        c.launch_id = Some(id.clone());
        assert!(!sp.wrapper_alive(&c), "nothing registered yet");
        // Nothing registered and cancellation requested: reports Cancelled promptly, no registration invented.
        assert_eq!(sp.wait_started(&c, &|| true), WaitOutcome::Cancelled);
        let t = std::thread::spawn({
            let id = id.clone();
            move || {
                std::thread::sleep(std::time::Duration::from_millis(150));
                let Probe::Alive { created } = SystemProbe.probe(std::process::id()) else { panic!("own process") };
                reg.wrapper_started(&id, std::process::id(), Some(created)).unwrap();
            }
        });
        let t0 = std::time::Instant::now();
        assert_eq!(sp.wait_started(&c, &never), WaitOutcome::Registered);
        assert!(t0.elapsed() >= std::time::Duration::from_millis(100), "it really waited for the wrapper");
        t.join().unwrap();
        assert!(sp.wrapper_alive(&c));
        // The same record does not confirm a different entry (wrong session).
        let other = call(AgentId::CODEX, &dir, Some("other"));
        let other = AgentCall { launch_id: Some(id), ..other };
        assert!(matches!(sp.wait_started(&other, &never), WaitOutcome::Rejected(_)));
        assert!(!sp.wrapper_alive(&other));
    }

    #[test]
    fn host_window_splits_of_three_or_more_need_an_explicit_opt_in_but_windows_tabs_and_pairs_never_do() {
        let o = |destination, arrangement, host_splits| LaunchOptions { destination, arrangement, host_splits, ..Default::default() };
        let host = o(Destination::Tab, Arrangement::Panes, false);
        assert!(split_problem(2, &host).is_none(), "two panes are a single command line");
        for n in [3, 4] {
            let why = split_problem(n, &host).unwrap();
            assert!(why.contains("wrong tab or pane") && why.contains("new window") && why.contains("host_splits"), "{why}");
        }
        assert!(split_problem(4, &o(Destination::Tab, Arrangement::Panes, true)).is_none(), "explicit opt-in");
        assert!(split_problem(4, &o(Destination::Window, Arrangement::Panes, false)).is_none(), "a dedicated window is safe");
        assert!(split_problem(4, &o(Destination::Tab, Arrangement::Tabs, false)).is_none(), "tabs never split anything");
        // The pipeline refuses before touching the registry or the terminal.
        let d = tempfile::tempdir().unwrap();
        let paths = crate::platform::AppPaths { config_file: d.path().join("c.toml"), data_dir: d.path().join("d") };
        let calls: Vec<AgentCall> = (0..3).map(|_| call(AgentId::CODEX, d.path().to_str().unwrap(), None)).collect();
        let err = launch_with_options(&calls, &paths, None, &host).unwrap_err();
        assert!(err.to_string().contains("wrong tab or pane"), "{err}");
        assert!(!paths.data_dir.join("registry.db").exists(), "nothing was recorded");
    }

    #[test]
    fn the_order_given_is_the_order_launched_never_reordered() {
        let me = Path::new("C:/x/agentterm.exe");
        let rev = [pair()[1].clone(), pair()[0].clone()];
        let o = LaunchOptions { codex_first: true, ..Default::default() };
        let a = strs(&wt_plan(me, &rev, &o, &HostWindow::Current, "w")[0].args);
        let first = a.iter().position(|s| s.starts_with("--agent=")).unwrap();
        assert_eq!(a[first], "--agent=claude");
    }

    #[test]
    fn tabs_arrangement_has_no_pane_limit_and_one_ordered_command() {
        let me = Path::new("C:/x/agentterm.exe");
        let o = LaunchOptions { arrangement: Arrangement::Tabs, ..Default::default() };
        let plan = wt_plan(me, &many(4), &o, &HostWindow::Current, "w");
        assert_eq!(plan.len(), 1);
        let a = strs(&plan[0].args);
        assert_eq!(
            (plan[0].calls.len(), a.iter().filter(|t| *t == "new-tab").count(), a.contains(&"split-pane".to_string())),
            (4, 4, false)
        );
        let dirs: Vec<&String> = a.iter().filter(|t| t.starts_with("--dir=")).collect();
        assert_eq!(dirs, ["--dir=C:/d0", "--dir=C:/d1", "--dir=C:/d2", "--dir=C:/d3"], "tabs open in the given order");
    }

    #[test]
    fn unsupported_or_cramped_pane_requests_are_explained_with_an_alternative() {
        // Counts above the verified maximum are refused and point at tabs.
        let why = pane_problem(MAX_PANES + 1, Layout::Side, None).unwrap();
        assert!(why.contains("separate tabs"), "{why}");
        assert!(pane_problem(VERIFIED_PANES, Layout::Side, None).is_none());
        // Space: three columns need 90x8, a 2x2 grid 60x16, three rows 30x24.
        let cols = pane_problem(3, Layout::Side, Some((80, 30)));
        if VERIFIED_PANES >= 3 {
            assert!(cols.as_deref().is_some_and(|m| m.contains("90x8") && m.contains("80x30") && m.contains("separate tabs")), "{cols:?}");
            assert!(pane_problem(3, Layout::Side, Some((90, 8))).is_none());
            assert!(pane_problem(3, Layout::Stacked, Some((120, 20))).is_some_and(|m| m.contains("30x24")));
        }
        if VERIFIED_PANES >= 4 {
            assert!(pane_problem(4, Layout::Side, Some((59, 40))).is_some());
            assert!(pane_problem(4, Layout::Stacked, Some((60, 16))).is_none());
        }
        assert!(pane_problem(2, Layout::Side, Some((50, 20))).is_some_and(|m| m.contains("60x8")), "two columns need 60 columns");
        assert!(pane_problem(2, Layout::Side, Some((60, 8))).is_none());
        assert!(pane_problem(1, Layout::Side, Some((5, 2))).is_none(), "a single session is never a pane problem");
    }

    #[test]
    fn the_pipeline_refuses_pane_counts_it_cannot_arrange_instead_of_falling_back() {
        let d = tempfile::tempdir().unwrap();
        let paths = crate::platform::AppPaths { config_file: d.path().join("c.toml"), data_dir: d.path().join("d") };
        let calls: Vec<AgentCall> = (0..MAX_PANES + 1).map(|_| call(AgentId::CODEX, d.path().to_str().unwrap(), None)).collect();
        let err = launch_with_options(&calls, &paths, None, &LaunchOptions::default()).unwrap_err();
        assert!(err.to_string().contains("separate tabs"), "{err}");
    }
}
