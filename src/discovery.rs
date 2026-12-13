//! Local discovery of recognized AI CLI tools. Discovery descriptors are deliberately separate from functional
//! history adapters: finding `gemini` on PATH says nothing about reading its history, so a discovery-only tool never
//! gains resume, preview, history or deletion capabilities.
//!
//! Safety: only catalog executable names are looked up (PATH, the documented npm global directory, an existing
//! configured path or a path the user chose); drives are never scanned. The only thing ever executed is the resolved
//! file with a fixed version argument, no shell, empty stdin, a hard timeout and bounded output. Credentials and
//! environment values are never read or stored.
use crate::agents::Capability;
use crate::domain::AgentId;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// What a recognized tool is. Installation of either kind says nothing about authentication or providers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKind {
    /// An interactive coding-agent CLI that AgentTerm can start in a directory.
    Cli,
    /// A local model runtime/server: it hosts models for other tools and is not itself a session-based agent CLI.
    ModelRuntime,
}

impl ToolKind {
    pub fn label(self) -> &'static str {
        match self {
            ToolKind::Cli => "CLI application",
            ToolKind::ModelRuntime => "model runtime (not an agent CLI)",
        }
    }
}

/// A recognized CLI. Executable names and installation mechanisms come from each tool's official documentation:
/// Gemini CLI (npm `@google/gemini-cli`), GitHub Copilot CLI (npm `@github/copilot`), Qwen Code (npm
/// `@qwen-code/qwen-code`), OpenCode (install script or npm `opencode-ai`), Aider (`aider-install`/pipx/uv),
/// Ollama (installer). `--version` is the conventional version flag; it is only ever run on the resolved executable.
#[derive(Clone, Copy, Debug)]
pub struct Descriptor {
    pub id: &'static str,
    pub kind: ToolKind,
    pub display: &'static str,
    /// Executable base names (no extension), in lookup order.
    pub executables: &'static [&'static str],
    /// Distributed through npm, whose documented default global directory on Windows is `%APPDATA%\npm`.
    pub npm_global: bool,
    pub version_args: &'static [&'static str],
}

pub const CATALOG: &[Descriptor] = &[
    Descriptor {
        id: "codex",
        kind: ToolKind::Cli,
        display: "Codex",
        executables: &["codex"],
        npm_global: true,
        version_args: &["--version"],
    },
    Descriptor {
        id: "claude",
        kind: ToolKind::Cli,
        display: "Claude",
        executables: &["claude"],
        npm_global: true,
        version_args: &["--version"],
    },
    Descriptor {
        id: "gemini",
        kind: ToolKind::Cli,
        display: "Gemini CLI",
        executables: &["gemini"],
        npm_global: true,
        version_args: &["--version"],
    },
    Descriptor {
        id: "opencode",
        kind: ToolKind::Cli,
        display: "OpenCode",
        executables: &["opencode"],
        npm_global: true,
        version_args: &["--version"],
    },
    Descriptor {
        id: "copilot",
        kind: ToolKind::Cli,
        display: "GitHub Copilot CLI",
        executables: &["copilot"],
        npm_global: true,
        version_args: &["--version"],
    },
    Descriptor {
        id: "qwen",
        kind: ToolKind::Cli,
        display: "Qwen Code",
        executables: &["qwen"],
        npm_global: true,
        version_args: &["--version"],
    },
    Descriptor {
        id: "aider",
        kind: ToolKind::Cli,
        display: "Aider",
        executables: &["aider"],
        npm_global: false,
        version_args: &["--version"],
    },
    Descriptor {
        id: "ollama",
        kind: ToolKind::ModelRuntime,
        display: "Ollama",
        executables: &["ollama"],
        npm_global: false,
        version_args: &["--version"],
    },
];

impl Descriptor {
    pub fn agent_id(&self) -> AgentId {
        AgentId::new(self.id).expect("catalog ids are valid")
    }
}

/// Checks the catalog itself: valid, unique ids and executable names that cannot escape their directory.
pub fn validate_catalog(catalog: &[Descriptor]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for d in catalog {
        AgentId::new(d.id).map_err(|e| e.to_string())?;
        if !seen.insert(d.id) {
            return Err(format!("duplicate catalog id '{}'", d.id));
        }
        if d.executables.is_empty() || d.display.is_empty() || d.version_args.is_empty() {
            return Err(format!("incomplete catalog entry '{}'", d.id));
        }
        for e in d.executables {
            if e.is_empty() || e.contains(['/', '\\', '.', ':', ' ']) {
                return Err(format!("unsafe executable name '{e}' for '{}'", d.id));
            }
        }
        for a in d.version_args {
            if a.contains(char::is_whitespace) || !a.starts_with('-') {
                return Err(format!("unsafe version argument '{a}' for '{}'", d.id));
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Configured,
    Path,
    KnownDir,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Configured => "configured path",
            Source::Path => "PATH",
            Source::KnownDir => "npm global directory",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Install {
    NotFound,
    /// Found and the version probe ran (the version may still be unknown).
    Detected,
    /// Found but could not be probed (spawn failure or timeout).
    Unavailable(String),
    /// Found and executed, but the answer does not look like a version of this tool.
    Incompatible(String),
}

impl Install {
    pub fn label(&self) -> &'static str {
        match self {
            Install::NotFound => "Not found",
            Install::Detected => "Detected",
            Install::Unavailable(_) => "Unavailable",
            Install::Incompatible(_) => "Incompatible",
        }
    }
    pub fn is_found(&self) -> bool {
        !matches!(self, Install::NotFound)
    }
}

/// Everything the Agents view shows about one recognized tool.
#[derive(Clone, Debug)]
pub struct AgentReport {
    pub id: AgentId,
    pub display: &'static str,
    pub install: Install,
    pub exe: Option<PathBuf>,
    pub source: Option<Source>,
    pub version: Option<String>,
    pub enabled: bool,
    /// A functional adapter is registered (history, launch). False means discovery only.
    pub functional: bool,
    /// Capabilities of the registered adapter; empty for discovery-only tools.
    pub capabilities: Vec<Capability>,
    pub errors: Vec<String>,
    /// Unix seconds of the last discovery in which the tool was detected.
    pub last_ok: Option<i64>,
}

impl AgentReport {
    /// What AgentTerm can do with this tool, from the registered adapter's verified capabilities.
    pub fn mode(&self) -> &'static str {
        if self.capabilities.contains(&Capability::DiscoverSessions) {
            "history adapter"
        } else if self.functional {
            "launch only"
        } else {
            "detection only"
        }
    }
}

/// What the user configured for one agent (read from `[agents.<id>]`).
#[derive(Clone, Debug, Default)]
pub struct AgentPrefs {
    pub executable: Option<PathBuf>,
    pub enabled: bool,
}

/// Remembered version answers keyed by the executable's identity, so unchanged installs are not probed again.
#[derive(Clone, Debug, Default)]
pub struct VersionCache(HashMap<PathBuf, (u64, i128, ProbeOutcome)>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeOutcome {
    Version(String),
    NoVersion(String),
    Failed(String),
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub timeout: Duration,
    pub max_output: usize,
    pub workers: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { timeout: Duration::from_secs(4), max_output: 4096, workers: 4 }
    }
}

/// Where executables are looked up (explicit so tests never depend on the real environment).
#[derive(Clone, Debug, Default)]
pub struct SearchEnv {
    pub path: Option<std::ffi::OsString>,
    pub appdata: Option<PathBuf>,
}

impl SearchEnv {
    pub fn from_process() -> SearchEnv {
        SearchEnv { path: std::env::var_os("PATH"), appdata: std::env::var_os("APPDATA").map(PathBuf::from) }
    }

    /// The process PATH plus the persistent user and machine PATH from the Windows registry, so a CLI installed
    /// after AgentTerm started (whose installer updated PATH) is found without restarting. Read-only; never
    /// modifies PATH. Blocking (two bounded `reg.exe` queries): call from a worker thread.
    pub fn from_system() -> SearchEnv {
        let mut env = SearchEnv::from_process();
        let extra = persistent_path_entries();
        if !extra.is_empty() {
            let mut dirs: Vec<PathBuf> = env.path.as_deref().map(|p| std::env::split_paths(p).collect()).unwrap_or_default();
            for e in extra {
                if !dirs.iter().any(|d| d.as_os_str().eq_ignore_ascii_case(e.as_os_str())) {
                    dirs.push(e);
                }
            }
            env.path = std::env::join_paths(dirs).ok();
        }
        env
    }
}

/// Expands `%NAME%` references from the process environment (unknown names are left out, never guessed).
fn expand_env(value: &str, lookup: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 1..];
        match tail.find('%') {
            Some(j) if j > 0 => {
                if let Some(v) = lookup(&tail[..j]) {
                    out.push_str(&v);
                }
                rest = &tail[j + 1..];
            }
            _ => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// Value of a `reg query ... /v Path` answer (`    Path    REG_EXPAND_SZ    C:\a;C:\b`).
fn parse_reg_path(output: &str) -> Option<String> {
    output.lines().find_map(|l| {
        let t = l.trim_start();
        if !t.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("path")) {
            return None;
        }
        let rest = t[4..].trim_start();
        let rest = rest.strip_prefix("REG_EXPAND_SZ").or_else(|| rest.strip_prefix("REG_SZ"))?;
        Some(rest.trim().to_string())
    })
}

/// Absolute directories from the registry's user and machine `Path` values (empty off Windows or on any failure).
fn persistent_path_entries() -> Vec<PathBuf> {
    #[cfg(not(windows))]
    {
        Vec::new()
    }
    #[cfg(windows)]
    {
        let Some(root) = std::env::var_os("SystemRoot").map(PathBuf::from) else { return Vec::new() };
        let reg = root.join("System32").join("reg.exe");
        let mut out = Vec::new();
        for key in [r"HKCU\Environment", r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment"] {
            let Some(text) = run_reg(&reg, key) else { continue };
            let Some(value) = parse_reg_path(&text) else { continue };
            let value = expand_env(&value, &|n| std::env::var(n).ok());
            out.extend(std::env::split_paths(&value).filter(|p| p.is_absolute()));
        }
        out
    }
}

#[cfg(windows)]
fn run_reg(reg: &Path, key: &str) -> Option<String> {
    use std::os::windows::process::CommandExt;
    let mut child = Command::new(reg)
        .args(["query", key, "/v", "Path"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.by_ref().take(64 << 10).read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    match rx.recv_timeout(Duration::from_secs(3)) {
        Ok(buf) => {
            let _ = child.wait();
            Some(String::from_utf8_lossy(&buf).into_owned())
        }
        Err(_) => {
            let _ = child.kill(); // our own child, by handle
            let _ = child.wait();
            None
        }
    }
}

const EXTS: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[""] };

fn is_regular(p: &Path) -> bool {
    std::fs::symlink_metadata(p).map(|m| m.is_file() || m.file_type().is_symlink()).unwrap_or(false) && p.is_file()
}

/// Resolves the executable of `d`: configured path first (must be an existing file), then PATH, then the npm global
/// directory. Never searches anything else.
pub fn resolve(d: &Descriptor, configured: Option<&Path>, env: &SearchEnv) -> Option<(PathBuf, Source)> {
    if let Some(p) = configured.filter(|p| !p.as_os_str().is_empty()) {
        return is_regular(p).then(|| (p.to_path_buf(), Source::Configured));
    }
    let mut dirs: Vec<(PathBuf, Source)> = Vec::new();
    if let Some(path) = &env.path {
        dirs.extend(std::env::split_paths(path).filter(|p| p.is_absolute()).map(|p| (p, Source::Path)));
    }
    if d.npm_global
        && let Some(a) = &env.appdata
    {
        dirs.push((a.join("npm"), Source::KnownDir));
    }
    for (dir, src) in dirs {
        for name in d.executables {
            for ext in EXTS {
                let cand = dir.join(format!("{name}{ext}"));
                if is_regular(&cand) {
                    return Some((cand, src));
                }
            }
        }
    }
    None
}

fn identity(p: &Path) -> Option<(u64, i128)> {
    let md = std::fs::metadata(p).ok()?;
    let m = md.modified().ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_nanos() as i128;
    Some((md.len(), m))
}

fn clean_line(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(60).collect::<String>().trim().to_string()
}

/// Runs `exe args` with no shell, null stdin, a timeout and capped output; kills the child on timeout.
pub fn probe(exe: &Path, args: &[&str], limits: &Limits) -> ProbeOutcome {
    let mut cmd = Command::new(exe);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return ProbeOutcome::Failed(format!("could not start: {e}")),
    };
    let buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let readers: Vec<_> = [
        child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
        child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|mut r| {
        let (buf, cap) = (buf.clone(), limits.max_output);
        // Detached on purpose: a grandchild holding the pipe must not be able to block discovery.
        std::thread::spawn(move || {
            let mut chunk = [0u8; 512];
            while let Ok(n) = r.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let mut b = buf.lock().unwrap_or_else(|e| e.into_inner());
                let room = cap.saturating_sub(b.len());
                b.extend_from_slice(&chunk[..n.min(room)]);
            }
        })
    })
    .collect();
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) if start.elapsed() >= limits.timeout => {
                let _ = child.kill(); // our own child, by handle
                let _ = child.wait();
                return ProbeOutcome::Failed(format!("timed out after {} ms", limits.timeout.as_millis()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => break Err(e),
        }
    };
    // Give the readers a moment to drain what the finished process wrote.
    let deadline = Instant::now() + Duration::from_millis(300);
    while readers.iter().any(|h| !h.is_finished()) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let text = String::from_utf8_lossy(&buf.lock().unwrap_or_else(|e| e.into_inner())).into_owned();
    let line = text.lines().map(clean_line).find(|l| !l.is_empty()).unwrap_or_default();
    match status {
        Err(e) => ProbeOutcome::Failed(format!("could not wait: {e}")),
        Ok(s) if !s.success() => {
            ProbeOutcome::NoVersion(format!("exited with {}", s.code().map(|c| c.to_string()).unwrap_or_else(|| "a signal".into())))
        }
        Ok(_) if line.chars().any(|c| c.is_ascii_digit()) => ProbeOutcome::Version(line),
        Ok(_) => ProbeOutcome::NoVersion("the output contains no version number".into()),
    }
}

/// What the registered adapters provide (empty slice means every tool is discovery only).
pub struct Functional<'a>(pub &'a [(AgentId, &'static [Capability])]);

impl Functional<'_> {
    fn caps(&self, id: AgentId) -> Option<&'static [Capability]> {
        self.0.iter().find(|(a, _)| *a == id).map(|(_, c)| *c)
    }
}

pub struct Inputs<'a> {
    pub catalog: &'a [Descriptor],
    pub prefs: &'a (dyn Fn(AgentId) -> AgentPrefs + Sync),
    pub functional: Functional<'a>,
    pub env: SearchEnv,
    pub limits: Limits,
    pub previous: &'a [AgentReport],
    pub now: i64,
}

/// Runs discovery with bounded concurrency. A failing probe only affects its own report. `cancel` stops starting new
/// probes (tools not reached keep their previous report).
pub fn discover(inp: &Inputs, cache: &VersionCache, cancel: &AtomicBool) -> (Vec<AgentReport>, VersionCache) {
    let n = inp.catalog.len();
    let next = AtomicUsize::new(0);
    let slots: Mutex<Vec<Option<Entry>>> = Mutex::new(vec![None; n]);
    let workers = inp.limits.workers.clamp(1, 8).min(n.max(1));
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= n || cancel.load(Ordering::SeqCst) {
                        break;
                    }
                    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| one(inp, &inp.catalog[i], cache)));
                    if let Ok(r) = r {
                        slots.lock().unwrap_or_else(|e| e.into_inner())[i] = Some(r);
                    }
                }
            });
        }
    });
    let mut reports = Vec::with_capacity(n);
    let mut out_cache = VersionCache::default();
    for (i, slot) in slots.into_inner().unwrap_or_else(|e| e.into_inner()).into_iter().enumerate() {
        match slot {
            Some((rep, c)) => {
                if let Some((p, size, m, o)) = c {
                    out_cache.0.insert(p, (size, m, o));
                }
                reports.push(rep);
            }
            None => {
                let id = inp.catalog[i].agent_id();
                reports.push(inp.previous.iter().find(|r| r.id == id).cloned().unwrap_or_else(|| unknown_report(inp, &inp.catalog[i])));
            }
        }
    }
    (reports, out_cache)
}

fn unknown_report(inp: &Inputs, d: &Descriptor) -> AgentReport {
    let id = d.agent_id();
    let caps = inp.functional.caps(id);
    AgentReport {
        id,
        display: d.display,
        install: Install::NotFound,
        exe: None,
        source: None,
        version: None,
        enabled: (inp.prefs)(id).enabled,
        functional: caps.is_some(),
        capabilities: caps.map(|c| c.to_vec()).unwrap_or_default(),
        errors: vec!["not checked yet".into()],
        last_ok: None,
    }
}

type Entry = (AgentReport, Option<(PathBuf, u64, i128, ProbeOutcome)>);

fn one(inp: &Inputs, d: &Descriptor, cache: &VersionCache) -> Entry {
    let id = d.agent_id();
    let prefs = (inp.prefs)(id);
    let mut rep = unknown_report(inp, d);
    rep.errors.clear();
    rep.last_ok = inp.previous.iter().find(|r| r.id == id).and_then(|r| r.last_ok);
    let Some((exe, source)) = resolve(d, prefs.executable.as_deref(), &inp.env) else {
        if let Some(p) = prefs.executable.as_ref().filter(|p| !p.as_os_str().is_empty()) {
            rep.errors.push(format!("configured executable {} is not an existing file", p.display()));
        }
        return (rep, None);
    };
    rep.exe = Some(exe.clone());
    rep.source = Some(source);
    let ident = identity(&exe);
    let outcome = match (ident, cache.0.get(&exe)) {
        (Some((size, m)), Some((cs, cm, o))) if *cs == size && *cm == m => o.clone(),
        _ => probe(&exe, d.version_args, &inp.limits),
    };
    match &outcome {
        ProbeOutcome::Version(v) => {
            rep.install = Install::Detected;
            rep.version = Some(v.clone());
            rep.last_ok = Some(inp.now);
        }
        ProbeOutcome::NoVersion(why) => {
            rep.install = Install::Incompatible(why.clone());
            rep.errors.push(format!("version probe: {why}"));
        }
        ProbeOutcome::Failed(why) => {
            rep.install = Install::Unavailable(why.clone());
            rep.errors.push(format!("version probe: {why}"));
        }
    }
    // Failures are not cached: the next refresh tries again.
    let keep = matches!(outcome, ProbeOutcome::Version(_)).then(|| ident.map(|(s, m)| (exe, s, m, outcome))).flatten();
    (rep, keep)
}

/// Capabilities a discovery-only tool may show: none. Kept as a function so the rule has one home.
pub fn discovery_only_capabilities() -> &'static [Capability] {
    &[]
}

/// Placeholder reports shown before the first discovery finished.
pub fn pending(catalog: &[Descriptor], prefs: &dyn Fn(AgentId) -> AgentPrefs, functional: &Functional) -> Vec<AgentReport> {
    catalog
        .iter()
        .map(|d| {
            let id = d.agent_id();
            let caps = functional.caps(id);
            AgentReport {
                id,
                display: d.display,
                install: Install::NotFound,
                exe: None,
                source: None,
                version: None,
                enabled: prefs(id).enabled,
                functional: caps.is_some(),
                capabilities: caps.map(|c| c.to_vec()).unwrap_or_default(),
                errors: vec!["not checked yet".into()],
                last_ok: None,
            }
        })
        .collect()
}

#[cfg(test)]
mod path_tests {
    use super::*;

    #[test]
    fn parses_reg_output_and_expands_known_variables_only() {
        let out = "\r\nHKEY_CURRENT_USER\\Environment\r\n    Path    REG_EXPAND_SZ    %USERPROFILE%\\bin;C:\\Tools;%NOPE%\\x\r\n";
        let v = parse_reg_path(out).unwrap();
        assert_eq!(v, "%USERPROFILE%\\bin;C:\\Tools;%NOPE%\\x");
        let e = expand_env(&v, &|n| (n == "USERPROFILE").then(|| "C:\\Users\\u".to_string()));
        assert_eq!(e, "C:\\Users\\u\\bin;C:\\Tools;\\x");
        assert!(parse_reg_path("ERROR: The system was unable to find the specified registry key").is_none());
        assert_eq!(expand_env("100%", &|_| None), "100%", "a lone percent sign is kept");
    }
}
