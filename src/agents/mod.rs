//! Agent adapter contract and shared helpers.
pub mod claude;
pub mod codex;
pub mod codex_native;
pub mod custom;
pub mod gemini;
pub mod jsonl;
pub mod known;
pub mod opencode;

use crate::config::Config;
use crate::domain::{AgentId, LaunchSpec, Message, Profile, ResumeIssue, Role, Session};
use crate::error::{Error, Result};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct StorageRoot {
    pub path: PathBuf,
    pub archived: bool,
    /// Profile owning this root, when the root is profile-specific.
    pub profile_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SessionFile {
    pub path: PathBuf,
    pub root: StorageRoot,
    pub size: u64,
    pub mtime_ns: i128,
}

impl SessionFile {
    pub fn mtime_secs(&self) -> i64 {
        (self.mtime_ns / 1_000_000_000) as i64
    }
}

/// What message text to collect while parsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Content {
    None,
    /// Bounded text for full-text indexing.
    Index,
    /// The last N messages, for preview.
    Tail(usize),
}

#[derive(Debug)]
pub struct Parsed {
    pub session: Session,
    pub messages: Vec<Message>,
}

/// Conversation times (Unix seconds) as the agent's own metadata store records them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeTimes {
    pub created: i64,
    pub updated: i64,
}

/// One conversation as the agent's own metadata store lists it.
#[derive(Clone, Debug)]
pub struct NativeEntry {
    pub id: String,
    pub archived: bool,
    /// Internal subagent thread (not user-visible resumable history).
    pub subagent: bool,
    /// The conversation file the store points to exists locally (as `.jsonl` or its `.jsonl.zst` form).
    pub file_exists: bool,
    /// The native store records no user prompt for this thread (it has nothing a picker could title or resume by).
    pub no_prompt: bool,
}

#[derive(Clone, Debug)]
pub struct NativeAudit {
    /// Store the entries came from (file name only).
    pub source: String,
    pub entries: Vec<NativeEntry>,
}

/// Counts only (never content) describing how AgentTerm's index relates to an agent's native metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativeComparison {
    pub native_total: usize,
    pub subagent: usize,
    pub archived: usize,
    /// User-visible native records whose conversation file is missing locally (cannot be listed or resumed here).
    pub no_local_file: usize,
    /// Local-file records the native store itself lists without any user prompt (not indexed, by the same rule).
    pub no_prompt: usize,
    /// Records with a local file and a prompt that AgentTerm has not indexed: unexplained.
    pub not_indexed: usize,
    /// Indexed conversations the native store does not list.
    pub index_only: usize,
}

impl NativeAudit {
    pub fn compare(&self, indexed_native_ids: &std::collections::HashSet<String>) -> NativeComparison {
        let mut c = NativeComparison { native_total: self.entries.len(), ..Default::default() };
        let mut known = std::collections::HashSet::new();
        for e in &self.entries {
            known.insert(e.id.as_str());
            if e.subagent {
                c.subagent += 1;
                continue;
            }
            c.archived += usize::from(e.archived);
            if !e.file_exists {
                c.no_local_file += 1;
            } else if !indexed_native_ids.contains(&e.id) {
                if e.no_prompt {
                    c.no_prompt += 1;
                } else {
                    c.not_indexed += 1;
                }
            }
        }
        c.index_only = indexed_native_ids.iter().filter(|id| !known.contains(id.as_str())).count();
        c
    }
}

#[derive(Clone, Debug, Default)]
pub struct Installation {
    pub executable: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct ResumeRequest {
    pub native_id: String,
    pub profile: Option<Profile>,
    pub cwd: Option<PathBuf>,
}

/// What an agent integration can do. Anything not listed is unsupported, never assumed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    DetectInstallation,
    Profiles,
    DiscoverSessions,
    ReadHistory,
    NewSession,
    ResumeSession,
    /// Remove an original local conversation record (adapter-owned session file only).
    DeleteSession,
    LiveMonitor,
}

impl Capability {
    pub const FULL: &'static [Capability] = &[
        Capability::DetectInstallation,
        Capability::Profiles,
        Capability::DiscoverSessions,
        Capability::ReadHistory,
        Capability::NewSession,
        Capability::ResumeSession,
        Capability::DeleteSession,
        Capability::LiveMonitor,
    ];
}

pub trait AgentAdapter: Send + Sync {
    /// Declared capabilities. Defaults to none-assumed would hide existing adapters, so built-in Codex and Claude
    /// declare the full set explicitly; a new adapter must list exactly what it implements.
    fn capabilities(&self) -> &'static [Capability];
    /// `false` when the user disabled this agent in AgentTerm (launching is refused; histories stay readable).
    fn launch_enabled(&self) -> bool {
        true
    }
    /// Applies the user's enable/disable choice without rebuilding the adapter.
    fn set_launch_enabled(&self, _enabled: bool) {}
    /// Name shown in the UI (the registry publishes it for the agent's id).
    fn display_name(&self) -> &'static str;
    /// Presentation color role; always accompanied by the display name in the UI.
    fn color(&self) -> crate::domain::AgentColor {
        crate::domain::AgentColor::Neutral
    }
    /// Executable file names of this agent's own processes (matched by name only; command lines are never read).
    fn process_names(&self) -> &'static [&'static str] {
        &[]
    }
    /// Generic runtimes that may host this agent (for example `node`): a running host makes activity uncertain.
    fn host_runtimes(&self) -> &'static [&'static str] {
        &[]
    }
    fn kind(&self) -> AgentId;
    fn detect_installation(&self) -> Installation;
    fn discover_profiles(&self) -> Vec<Profile>;
    fn storage_roots(&self) -> Vec<StorageRoot>;
    /// Enumerates candidate primary-conversation files. Never follows links.
    fn discover_sessions(&self) -> Vec<SessionFile>;
    /// Parses one file. `Ok(None)` means it is not a primary conversation.
    fn read_session(&self, file: &SessionFile, content: Content) -> Result<Option<Parsed>>;
    fn create_resume_launch_spec(&self, req: &ResumeRequest) -> Result<LaunchSpec>;
    fn create_new_session_launch_spec(&self, dir: &Path, profile: Option<&Profile>) -> Result<LaunchSpec>;
    /// Runs the installed CLI's help to confirm needed flags exist (spawns a process).
    fn validate_capabilities(&self) -> Vec<String>;
    /// Reports problems that make a plain resume unsafe.
    fn resume_issue(&self, session: &Session, profiles: &[Profile]) -> Option<ResumeIssue>;

    /// Whether `*.jsonl.zst` conversation files are part of this agent's history (Codex stores older rollouts so).
    fn reads_zstd(&self) -> bool {
        false
    }

    /// Whether a file at `depth` components below a storage root can be a primary conversation.
    fn accepts_depth(&self, depth: usize) -> bool {
        depth >= 1
    }

    /// Resolves a single changed path to a candidate session file (no directory scan, never follows links).
    fn file_for_path(&self, path: &Path) -> Option<SessionFile> {
        if !(path.extension().is_some_and(|e| e.eq_ignore_ascii_case("jsonl")) || (self.reads_zstd() && jsonl::is_zst(path))) {
            return None;
        }
        let root = self.storage_roots().into_iter().find(|r| path.starts_with(&r.path))?;
        let depth = path.strip_prefix(&root.path).ok()?.components().count();
        if !self.accepts_depth(depth) {
            return None;
        }
        make_file(path.to_path_buf(), &root)
    }

    /// Names the agent itself recorded for conversations (for example a rename), by native id. Read-only; empty
    /// when the agent has no such store. These win over titles derived from the first prompt.
    fn native_titles(&self) -> std::collections::HashMap<String, String> {
        std::collections::HashMap::new()
    }

    /// Logical conversation times the agent itself recorded (native id -> times). Read-only; empty when the agent has
    /// no such store. They replace file-derived times in the index; the file modification time stays what drives
    /// incremental indexing and is the documented fallback for conversations without a native record.
    fn native_times(&self) -> std::collections::HashMap<String, NativeTimes> {
        std::collections::HashMap::new()
    }

    /// Read-only comparison material: the conversations the agent's own metadata store knows about, whether or not
    /// a conversation file exists locally. `None` when the agent has no such store or its version is unsupported.
    fn native_audit(&self) -> Option<NativeAudit> {
        None
    }

    /// Discovery descriptor for integrations that are not in the built-in catalog (declarative manifests).
    fn custom_descriptor(&self) -> Option<crate::discovery::Descriptor> {
        None
    }

    fn read_conversation(&self, session: &Session, tail: usize) -> Result<Vec<Message>> {
        let meta =
            std::fs::metadata(&session.source_path).map_err(crate::error::io_err(format!("reading {}", session.source_path.display())))?;
        let file = SessionFile {
            path: session.source_path.clone(),
            root: StorageRoot { path: PathBuf::new(), archived: session.archived, profile_id: session.profile_id.clone() },
            size: meta.len(),
            mtime_ns: 0,
        };
        Ok(self.read_session(&file, Content::Tail(tail))?.map(|p| p.messages).unwrap_or_default())
    }
}

/// The registered agent integrations: identity, presentation metadata, capabilities and adapter in one place.
/// Core services resolve agents here (or through [`adapter_for`] on the adapter slice) and check capabilities
/// instead of branching on specific agents.
#[derive(Default)]
pub struct AgentRegistry {
    adapters: Vec<Box<dyn AgentAdapter>>,
}

impl AgentRegistry {
    pub fn new() -> AgentRegistry {
        AgentRegistry::default()
    }

    /// Adds an integration. A second adapter with the same id is rejected (no identity collisions).
    pub fn register(&mut self, adapter: Box<dyn AgentAdapter>) -> Result<AgentId> {
        let id = adapter.kind();
        if self.adapters.iter().any(|a| a.kind() == id) {
            return Err(Error::Invalid(format!("agent '{id}' is already registered")));
        }
        id.set_descriptor(adapter.display_name(), adapter.color());
        self.adapters.push(adapter);
        Ok(id)
    }

    pub fn get(&self, id: AgentId) -> Option<&dyn AgentAdapter> {
        adapter_for(&self.adapters, id)
    }

    pub fn ids(&self) -> Vec<AgentId> {
        self.adapters.iter().map(|a| a.kind()).collect()
    }

    /// Declared capabilities; an unregistered agent has none.
    pub fn capabilities(&self, id: AgentId) -> &'static [Capability] {
        self.get(id).map(|a| a.capabilities()).unwrap_or(&[])
    }

    pub fn supports(&self, id: AgentId, cap: Capability) -> bool {
        self.capabilities(id).contains(&cap)
    }

    /// Resolves an adapter and proves it supports `cap`; unsupported operations are explicit errors.
    pub fn require(&self, id: AgentId, cap: Capability) -> Result<&dyn AgentAdapter> {
        require_capability(&self.adapters, id, cap)
    }

    pub fn as_slice(&self) -> &[Box<dyn AgentAdapter>] {
        &self.adapters
    }

    pub fn into_adapters(self) -> Vec<Box<dyn AgentAdapter>> {
        self.adapters
    }
}

/// Like [`AgentRegistry::require`] for code that holds the adapter slice.
pub fn require_capability(adapters: &[Box<dyn AgentAdapter>], id: AgentId, cap: Capability) -> Result<&dyn AgentAdapter> {
    let adapter = adapter_for(adapters, id).ok_or(Error::AgentMissing(id.label()))?;
    if adapter.capabilities().contains(&cap) {
        Ok(adapter)
    } else {
        Err(Error::Invalid(format!("{} does not support {cap:?}", id.label())))
    }
}

/// The production integrations: Codex, Claude Code, Gemini CLI and OpenCode.
pub fn build_adapters(cfg: &Config) -> Vec<Box<dyn AgentAdapter>> {
    let mut r = AgentRegistry::new();
    for a in [
        Box::new(codex::CodexAdapter::new(cfg)) as Box<dyn AgentAdapter>,
        Box::new(claude::ClaudeAdapter::new(cfg)),
        Box::new(gemini::GeminiAdapter::new(cfg)),
        Box::new(opencode::OpenCodeAdapter::new(cfg)),
    ] {
        r.register(a).expect("built-in agent ids are distinct");
    }
    // Approved declarative integrations; invalid, unapproved or conflicting manifests never block the others.
    if let Some(dir) = &cfg.integrations_dir {
        let approvals = crate::manifest::Approvals::load(dir);
        for entry in crate::manifest::load_dir(dir) {
            if let (crate::manifest::Status::Approved, Some(m)) = (&entry.status, entry.manifest)
                && let Some(approval) = approvals.approved.get(&m.id).cloned()
                && let Ok(adapter) = custom::CustomAdapter::new(m, cfg)
            {
                let _ = r.register(Box::new(adapter.pin(approval)));
            }
        }
    }
    // Recognized tools with a documented bare launch; a user manifest for the same id takes precedence.
    for m in known::launch_only_manifests() {
        if let Ok(adapter) = custom::CustomAdapter::new(m, cfg) {
            let _ = r.register(Box::new(adapter));
        }
    }
    r.into_adapters()
}

pub fn adapter_for(adapters: &[Box<dyn AgentAdapter>], kind: AgentId) -> Option<&dyn AgentAdapter> {
    adapters.iter().find(|a| a.kind() == kind).map(|b| b.as_ref())
}

// ---- shared helpers ----

/// Session ids are passed as CLI arguments; reject anything that could be parsed as an option.
pub fn valid_native_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

pub fn project_name(cwd: Option<&Path>) -> Option<String> {
    cwd.and_then(|p| p.file_name()).map(|n| crate::sanitize::one_line(&n.to_string_lossy(), 80)).filter(|s| !s.is_empty())
}

/// Messages that agents inject into the transcript rather than the user typing them.
pub fn is_injected(text: &str) -> bool {
    let t = text.trim_start();
    const PREFIXES: [&str; 12] = [
        "<environment_context",
        "<user_instructions",
        "<system-reminder",
        "<command-",
        "<local-command-",
        "<ide_",
        "<INSTRUCTIONS>",
        "<permissions",
        "<turn_aborted",
        "<user_action",
        "# AGENTS.md instructions",
        "Caveat: The messages below",
    ];
    PREFIXES.iter().any(|p| t.starts_with(p))
}

pub fn title_from(text: &str) -> Option<String> {
    let first = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let t = crate::sanitize::one_line(first, 100);
    (!t.is_empty()).then_some(t)
}

const MAX_MESSAGE_CHARS: usize = 4000;
const MAX_INDEX_CHARS: usize = 2_000_000;

/// Gathers bounded message text according to the requested [`Content`] mode.
pub struct Collector {
    mode: Content,
    msgs: VecDeque<Message>,
    chars: usize,
}

impl Collector {
    pub fn new(mode: Content) -> Self {
        Collector { mode, msgs: VecDeque::new(), chars: 0 }
    }
    pub fn push(&mut self, role: Role, text: &str) {
        match self.mode {
            Content::None => {}
            Content::Index => {
                if self.chars >= MAX_INDEX_CHARS {
                    return;
                }
                let t = crate::sanitize::truncate_chars(&crate::sanitize::clean(text, true), MAX_MESSAGE_CHARS);
                self.chars += t.len();
                self.msgs.push_back(Message { role, text: t });
            }
            Content::Tail(n) => {
                if n == 0 {
                    return;
                }
                if self.msgs.len() == n {
                    self.msgs.pop_front();
                }
                let t = crate::sanitize::truncate_chars(&crate::sanitize::clean(text, true), MAX_MESSAGE_CHARS);
                self.msgs.push_back(Message { role, text: t });
            }
        }
    }
    pub fn finish(self) -> Vec<Message> {
        self.msgs.into()
    }
}

/// Recursively lists `.jsonl` files without following symlinks or junctions.
pub fn walk_jsonl(root: &Path, max_depth: usize, out: &mut Vec<PathBuf>) {
    walk_sessions(root, max_depth, false, out);
}

/// Like [`walk_jsonl`]; with `zstd` it also lists `*.jsonl.zst` files.
pub fn walk_sessions(root: &Path, max_depth: usize, zstd: bool, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(root) else { return };
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let p = entry.path();
        if ft.is_dir() {
            if max_depth > 0 {
                walk_sessions(&p, max_depth - 1, zstd, out);
            }
        } else if ft.is_file() && (p.extension().is_some_and(|e| e.eq_ignore_ascii_case("jsonl")) || (zstd && jsonl::is_zst(&p))) {
            out.push(p);
        }
    }
}

pub fn make_file(path: PathBuf, root: &StorageRoot) -> Option<SessionFile> {
    let md = std::fs::symlink_metadata(&path).ok()?;
    if !md.is_file() {
        return None;
    }
    let mtime_ns = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos() as i128).unwrap_or(0);
    Some(SessionFile { path, root: root.clone(), size: md.len(), mtime_ns })
}

/// Executable of a cataloged tool: configured path, PATH, then the documented npm global directory.
pub fn resolve_cataloged(id: &str, configured: Option<&Path>) -> Option<PathBuf> {
    let d = crate::discovery::CATALOG.iter().find(|d| d.id == id)?;
    crate::discovery::resolve(d, configured, &crate::discovery::SearchEnv::from_process()).map(|(p, _)| p)
}

pub fn run_help(exe: &Path, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(exe).args(args).output().ok()?;
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    out.status.success().then_some(s)
}

pub fn base_spec(program: PathBuf, args: Vec<std::ffi::OsString>, cwd: Option<PathBuf>, title: String) -> LaunchSpec {
    LaunchSpec { program, args, cwd, env: Vec::new(), title }
}

pub fn require_dir(dir: &Path) -> Result<()> {
    if dir.is_dir() { Ok(()) } else { Err(Error::DirectoryMissing(dir.to_path_buf())) }
}

pub fn dir_issue(session: &Session) -> Option<ResumeIssue> {
    match &session.working_directory {
        None => Some(ResumeIssue::UnknownDirectory),
        Some(d) if !d.is_dir() => Some(ResumeIssue::MissingDirectory(d.clone())),
        Some(_) => None,
    }
}
