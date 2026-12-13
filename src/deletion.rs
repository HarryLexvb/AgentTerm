//! Safe deletion of original conversation records: Discover -> Validate -> Preview -> Confirm -> Execute -> Reconcile.
//!
//! Only the session file an adapter reported (`Session::source_path`) is ever removed, and only after it is proven to
//! be a regular file below one of that adapter's storage roots (no links, no traversal), not in use, and unchanged
//! since the preview. Credentials, settings, plugins, MCP configuration, skills, shared indexes (such as Codex's
//! `history.jsonl`/`session_index.jsonl`), sidecar folders and project files are never touched. Remote or cloud copies
//! are out of scope: only local files are removed, and no secure erasure is claimed.
use crate::agents::{AgentAdapter, adapter_for};
use crate::domain::{AgentId, Session};
use crate::error::{Error, Result, io_err};
use crate::platform::AppPaths;
use crate::procscan::{Activity, ProcessLister, assess};
use crate::registry::{ProcessProbe, Registry};
use crate::storage::{Filter, Store};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// A file modified more recently than this may still be written by a running agent (activity we cannot see).
pub const RECENT_SECS: i64 = 300;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Explicit sessions (internal ids).
    Sessions(Vec<String>),
    /// Every session recorded for a project directory (Windows path identity).
    Project(PathBuf),
    /// Every session of an agent, optionally limited to one profile.
    Agent { agent: AgentId, profile: Option<String> },
    /// Every session of the explicitly listed agents.
    AllOf(Vec<AgentId>),
}

impl Scope {
    pub fn label(&self) -> String {
        match self {
            Scope::Sessions(v) => format!("{} selected conversation(s)", v.len()),
            Scope::Project(p) => format!("all conversations of project {}", p.display()),
            Scope::Agent { agent, profile: None } => format!("all {} conversations", agent.label()),
            Scope::Agent { agent, profile: Some(p) } => format!("all {} conversations of profile {p}", agent.label()),
            Scope::AllOf(a) => format!("all conversations of {}", a.iter().map(|a| a.label()).collect::<Vec<_>>().join(" and ")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Move the file into AgentTerm's trash folder (restorable by moving it back; see the manifest next to it).
    Quarantine,
    /// Remove the file. Not recoverable (and not securely erased).
    Permanent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Active(String),
    RecentlyModified,
    OutsideRoot,
    LinkOrReparse,
    NotRegularFile,
    Missing,
    UnsupportedAgent,
    /// The agent has running processes and bulk deletion cannot tell which conversations they own.
    AgentRunning(String),
    /// Whether the agent is running cannot be established and the user has not confirmed that it is closed.
    AgentUncertain(String),
    /// Kept because the user chose to preserve favorites (never set by complete cleanup or explicit selections).
    KeptFavorite,
    /// Kept because archived conversations are not part of this cleanup (never set by complete cleanup).
    KeptArchived,
}

impl Block {
    /// Kept by the user's own choice (not a safety refusal).
    pub fn is_preserved(&self) -> bool {
        matches!(self, Block::KeptFavorite | Block::KeptArchived)
    }

    pub fn describe(&self) -> String {
        match self {
            Block::Active(s) => format!("in use: {s}"),
            Block::RecentlyModified => "modified in the last 5 minutes; it may be in use, so it is treated as active".into(),
            Block::OutsideRoot => "not inside the agent's history folder".into(),
            Block::LinkOrReparse => "reached through a link or junction".into(),
            Block::NotRegularFile => "not a regular conversation file (.jsonl or .jsonl.zst)".into(),
            Block::Missing => "the file no longer exists".into(),
            Block::UnsupportedAgent => "this agent does not support deletion".into(),
            Block::KeptFavorite => "favorite, kept as requested".into(),
            Block::KeptArchived => "archived, kept (only complete cleanup includes archived conversations)".into(),
            Block::AgentRunning(a) => format!(
                "{a} appears to be running, and a bulk deletion cannot tell which conversations it uses. Close every {a} window and tab yourself, then try again (AgentTerm never closes agents)"
            ),
            Block::AgentUncertain(a) => format!(
                "AgentTerm cannot verify that {a} is closed (the process list is unavailable or a generic runtime such as node is running). Close every {a} instance, then confirm that they are closed"
            ),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub session: Session,
    pub size: u64,
    pub mtime_ns: i128,
    pub block: Option<Block>,
}

/// What a bulk cleanup preserves. Explicit selections (`Scope::Sessions`) ignore it: the user named those conversations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub keep_favorites: bool,
    pub keep_archived: bool,
    /// Complete cleanup: favorites and archived conversations are included and the phrase to type is `DELETE ALL`.
    /// Only protected (active, recently modified, running agent) and unsupported conversations remain, and are reported.
    pub complete: bool,
}

impl Options {
    /// The standard cleanup: favorites and archived conversations stay.
    pub fn standard() -> Options {
        Options { keep_favorites: true, keep_archived: true, complete: false }
    }

    pub fn complete() -> Options {
        Options { keep_favorites: false, keep_archived: false, complete: true }
    }
}

/// How the candidates of a plan break down, for the cleanup dialog.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub deletable: usize,
    pub bytes: u64,
    pub kept_favorites: usize,
    pub kept_archived: usize,
    /// Skipped because the conversation or its agent is (or may be) running, or was just modified.
    pub active: usize,
    pub unsupported: usize,
    /// Links, paths outside the history folders, missing or irregular files.
    pub unsafe_or_missing: usize,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub scope: Scope,
    pub options: Options,
    pub mode: Mode,
    pub items: Vec<Item>,
    /// Process activity per affected agent at planning time.
    pub activity: Vec<(AgentId, Activity)>,
    /// The user stated that the affected agents are closed (needed only when activity is merely uncertain).
    pub agents_closed: bool,
}

/// Everything the safety checks consult besides the index: AgentTerm's own launch registry, process liveness and
/// the running-process list.
pub struct Guards<'a> {
    pub registry: Option<&'a Registry>,
    pub probe: &'a dyn ProcessProbe,
    pub lister: &'a dyn ProcessLister,
    pub agents_closed: bool,
}

impl Plan {
    pub fn deletable(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|i| i.block.is_none())
    }

    pub fn blocked(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|i| i.block.is_some())
    }

    pub fn deletable_count(&self) -> usize {
        self.deletable().count()
    }

    pub fn tally(&self) -> Tally {
        let mut t = Tally::default();
        for i in &self.items {
            match &i.block {
                None => {
                    t.deletable += 1;
                    t.bytes += i.size;
                }
                Some(Block::KeptFavorite) => t.kept_favorites += 1,
                Some(Block::KeptArchived) => t.kept_archived += 1,
                Some(Block::UnsupportedAgent) => t.unsupported += 1,
                Some(Block::Active(_) | Block::RecentlyModified | Block::AgentRunning(_) | Block::AgentUncertain(_)) => t.active += 1,
                Some(_) => t.unsafe_or_missing += 1,
            }
        }
        t
    }

    /// Bulk operations (anything but one explicit conversation) need a typed confirmation.
    pub fn requires_typed_confirmation(&self) -> bool {
        !matches!(&self.scope, Scope::Sessions(v) if v.len() == 1) && self.deletable_count() > 0
    }

    /// The exact phrase the user must type for a bulk operation.
    pub fn confirmation_phrase(&self) -> String {
        if self.options.complete { "DELETE ALL".to_string() } else { format!("DELETE {}", self.deletable_count()) }
    }

    /// Bulk = anything other than exactly one explicitly chosen conversation.
    pub fn is_bulk(&self) -> bool {
        !matches!(&self.scope, Scope::Sessions(_)) || self.items.len() > 1
    }

    /// Agents with detected or uncertain activity (shown as a warning even for a single conversation).
    pub fn activity_warnings(&self) -> Vec<String> {
        self.activity
            .iter()
            .filter_map(|(a, act)| match act {
                Activity::Idle => None,
                Activity::Detected(n) => {
                    Some(format!("{} has {n} running process(es); make sure this conversation is not open in one of them.", a.label()))
                }
                Activity::Uncertain => {
                    Some(format!("Cannot verify that {} is closed; make sure this conversation is not open.", a.label()))
                }
            })
            .collect()
    }

    pub fn recoverable(&self) -> bool {
        self.mode == Mode::Quarantine
    }

    /// (agent label, profile, count) groups for the preview.
    pub fn groups(&self) -> Vec<(String, String, usize)> {
        let mut v: Vec<(String, String, usize)> = Vec::new();
        for i in self.deletable() {
            let (a, p) = (i.session.agent.label().to_string(), i.session.profile_id.clone().unwrap_or_else(|| "default".into()));
            match v.iter_mut().find(|(x, y, _)| *x == a && *y == p) {
                Some(e) => e.2 += 1,
                None => v.push((a, p, 1)),
            }
        }
        v
    }
}

/// Per-agent result of an execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentTally {
    pub agent: AgentId,
    pub deleted: usize,
    pub skipped: usize,
    pub failed: usize,
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub deleted: Vec<String>,
    pub failed: Vec<(String, String)>,
    pub skipped: Vec<(String, String)>,
    pub trash_dir: Option<PathBuf>,
    /// Stopped by the user between conversations. Conversations already removed stay removed.
    pub cancelled: bool,
    /// Size of the history files removed (or moved to the trash).
    pub bytes: u64,
    pub by_agent: Vec<AgentTally>,
}

/// Progress and cancellation hooks of `execute_with`; the cleanup worker implements them, tests use `NoControl`.
pub trait Control {
    fn cancelled(&self) -> bool {
        false
    }
    fn progress(&self, _done: usize, _total: usize) {}
}

pub struct NoControl;
impl Control for NoControl {}

impl Outcome {
    pub fn summary(&self) -> String {
        let mut s = format!("Deleted {}", self.deleted.len());
        if !self.skipped.is_empty() {
            s.push_str(&format!(", skipped {}", self.skipped.len()));
        }
        if !self.failed.is_empty() {
            s.push_str(&format!(", failed {}", self.failed.len()));
        }
        s.push('.');
        if self.cancelled {
            s.push_str(" Cancelled; conversations already removed are not restored.");
        }
        if let Some(d) = &self.trash_dir {
            s.push_str(&format!(" Recoverable copies are in {}.", d.display()));
        }
        s
    }
}

pub(crate) fn strip_verbatim(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s).to_string())
}

pub(crate) fn is_link(md: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        md.file_type().is_symlink() || md.file_attributes() & REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        md.file_type().is_symlink()
    }
}

fn mtime_ns(md: &std::fs::Metadata) -> i128 {
    md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos() as i128).unwrap_or(0)
}

/// Proves that `session`'s file is a deletable, adapter-owned artifact. Returns its (size, mtime) identity.
fn validate(session: &Session, adapter: Option<&dyn AgentAdapter>, now: i64) -> std::result::Result<(u64, i128), Block> {
    let adapter = adapter.ok_or(Block::UnsupportedAgent)?;
    if !adapter.capabilities().contains(&crate::agents::Capability::DeleteSession) {
        return Err(Block::UnsupportedAgent);
    }
    let path = &session.source_path;
    let md = std::fs::symlink_metadata(path).map_err(|_| Block::Missing)?;
    if is_link(&md) {
        return Err(Block::LinkOrReparse);
    }
    let name_ok =
        path.extension().is_some_and(|e| e.eq_ignore_ascii_case("jsonl")) || (adapter.reads_zstd() && crate::agents::jsonl::is_zst(path));
    if !md.is_file() || !name_ok {
        return Err(Block::NotRegularFile);
    }
    let canon = strip_verbatim(&std::fs::canonicalize(path).map_err(|_| Block::Missing)?);
    // A canonical path that differs from the stored one means a link or junction was traversed.
    if crate::projects::path_key(&canon) != crate::projects::path_key(path) {
        return Err(Block::LinkOrReparse);
    }
    let in_root = adapter.storage_roots().iter().any(|r| {
        std::fs::canonicalize(&r.path).map(|c| canon.starts_with(strip_verbatim(&c)) && canon != strip_verbatim(&c)).unwrap_or(false)
    });
    if !in_root {
        return Err(Block::OutsideRoot);
    }
    let m = mtime_ns(&md);
    if now - ((m / 1_000_000_000) as i64) < RECENT_SECS {
        return Err(Block::RecentlyModified);
    }
    Ok((md.len(), m))
}

/// Discover + Validate: resolves the scope against the index and checks every candidate. Nothing is modified.
pub fn build_plan(store: &Store, adapters: &[Box<dyn AgentAdapter>], guards: &Guards, scope: Scope, mode: Mode, now: i64) -> Result<Plan> {
    build_plan_with(store, adapters, guards, scope, mode, Options::default(), now)
}

/// `build_plan` with a preservation policy for bulk scopes (see `Options`).
pub fn build_plan_with(
    store: &Store,
    adapters: &[Box<dyn AgentAdapter>],
    guards: &Guards,
    scope: Scope,
    mode: Mode,
    options: Options,
    now: i64,
) -> Result<Plan> {
    const ALL: usize = 1_000_000;
    let sessions: Vec<Session> = match &scope {
        Scope::Sessions(ids) => {
            let mut v = Vec::new();
            for id in ids {
                if let Some(s) = store.find(id)?
                    && !v.iter().any(|x: &Session| x.internal_id == s.internal_id)
                {
                    v.push(s);
                }
            }
            v
        }
        Scope::Project(p) => store.query(&Filter { project: Some(p.clone()), limit: ALL, ..Default::default() })?,
        Scope::Agent { agent, profile } => store
            .query(&Filter { agent: Some(*agent), limit: ALL, ..Default::default() })?
            .into_iter()
            .filter(|s| profile.as_ref().is_none_or(|p| s.profile_id.as_ref() == Some(p)))
            .collect(),
        Scope::AllOf(agents) => {
            let mut v = Vec::new();
            for a in agents {
                v.extend(store.query(&Filter { agent: Some(*a), limit: ALL, ..Default::default() })?);
            }
            v
        }
    };
    let names = guards.lister.exe_names();
    let mut activity: Vec<(AgentId, Activity)> = Vec::new();
    for sess in &sessions {
        if !activity.iter().any(|(a, _)| *a == sess.agent) {
            let act = adapter_for(adapters, sess.agent).map(|ad| assess(ad, names.as_deref())).unwrap_or(Activity::Uncertain);
            activity.push((sess.agent, act));
        }
    }
    let bulk = !matches!(&scope, Scope::Sessions(_)) || sessions.len() > 1;
    let items = sessions
        .into_iter()
        .map(|session| {
            let mut block = None;
            let (mut size, mut mtime) = (0, 0);
            match validate(&session, adapter_for(adapters, session.agent), now) {
                Ok((s, m)) => (size, mtime) = (s, m),
                Err(b) => block = Some(b),
            }
            if block.is_none() && !matches!(&scope, Scope::Sessions(_)) {
                if options.keep_favorites && session.favorite {
                    block = Some(Block::KeptFavorite);
                } else if options.keep_archived && session.archived {
                    block = Some(Block::KeptArchived);
                }
            }
            if block.is_none()
                && let Some(reg) = guards.registry
            {
                let live = reg.live_for_session(guards.probe, session.agent, &session.native_id, now).unwrap_or_default();
                if let Some(l) = live.first() {
                    block = Some(Block::Active(format!("launched by AgentTerm ({})", l.state.label())));
                }
            }
            if block.is_none() && bulk {
                let act = activity.iter().find(|(a, _)| *a == session.agent).map(|(_, a)| *a).unwrap_or(Activity::Uncertain);
                block = bulk_block(session.agent, act, guards.agents_closed);
            }
            Item { session, size, mtime_ns: mtime, block }
        })
        .collect();
    Ok(Plan { scope, options, mode, items, activity, agents_closed: guards.agents_closed })
}

/// Bulk policy: running processes of the agent always block; uncertainty blocks unless the user confirmed the agent is closed.
fn bulk_block(agent: AgentId, act: Activity, agents_closed: bool) -> Option<Block> {
    match act {
        Activity::Idle => None,
        Activity::Detected(_) => Some(Block::AgentRunning(agent.label().to_string())),
        Activity::Uncertain if agents_closed => None,
        Activity::Uncertain => Some(Block::AgentUncertain(agent.label().to_string())),
    }
}

#[derive(Serialize)]
struct ManifestLine<'a> {
    original: &'a str,
    quarantined: &'a str,
    internal_id: &'a str,
    agent: &'a str,
    profile: Option<&'a str>,
    at: i64,
}

fn quarantine(src: &Path, batch: &Path, session: &Session, now: i64, n: usize) -> Result<()> {
    let dir = batch.join(session.agent.as_str());
    std::fs::create_dir_all(&dir).map_err(io_err(format!("creating {}", dir.display())))?;
    let name = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "session.jsonl".into());
    let dest = dir.join(format!("{n:04}-{name}"));
    if std::fs::rename(src, &dest).is_err() {
        // Different volume: copy, verify the size, then remove the original.
        std::fs::copy(src, &dest).map_err(io_err(format!("copying to {}", dest.display())))?;
        let ok = std::fs::metadata(&dest).map(|d| d.len()).ok() == std::fs::metadata(src).map(|s| s.len()).ok();
        if !ok {
            let _ = std::fs::remove_file(&dest);
            return Err(Error::Invalid("the quarantined copy did not match the original".into()));
        }
        std::fs::remove_file(src).map_err(io_err(format!("removing {}", src.display())))?;
    }
    let line = serde_json::to_string(&ManifestLine {
        original: &src.to_string_lossy(),
        quarantined: &dest.to_string_lossy(),
        internal_id: &session.internal_id,
        agent: session.agent.as_str(),
        profile: session.profile_id.as_deref(),
        at: now,
    })
    .unwrap_or_default();
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(batch.join("manifest.jsonl"))
        .map_err(io_err("writing the trash manifest"))?;
    writeln!(f, "{line}").map_err(io_err("writing the trash manifest"))
}

/// Execute + Reconcile. Every item is re-validated and compared with the previewed identity immediately before it is
/// removed; the index (sessions, searchable text, favorites/aliases) is reconciled per deleted conversation.
pub fn execute(plan: &Plan, store: &mut Store, adapters: &[Box<dyn AgentAdapter>], guards: &Guards, paths: &AppPaths, now: i64) -> Outcome {
    execute_with(plan, store, adapters, guards, paths, now, &NoControl)
}

/// `execute` with progress and cancellation. Cancellation is honored between conversations: the one in flight
/// finishes, the rest are reported as skipped, and nothing already removed is restored.
pub fn execute_with(
    plan: &Plan,
    store: &mut Store,
    adapters: &[Box<dyn AgentAdapter>],
    guards: &Guards,
    paths: &AppPaths,
    now: i64,
    ctl: &dyn Control,
) -> Outcome {
    let mut out = Outcome::default();
    let mut names = guards.lister.exe_names();
    let mut listed = std::time::Instant::now();
    let bulk = plan.is_bulk();
    let batch = paths.data_dir.join("trash").join(format!("{now}"));
    let total = plan.items.len();
    for (n, item) in plan.items.iter().enumerate() {
        let id = item.session.internal_id.clone();
        if n % 8 == 0 || n + 1 == total {
            ctl.progress(n, total);
        }
        if out.cancelled || ctl.cancelled() {
            out.cancelled = true;
            out.skipped.push((id, "cancelled before it was removed".into()));
            continue;
        }
        if let Some(b) = &item.block {
            out.skipped.push((id, b.describe()));
            continue;
        }
        match validate(&item.session, adapter_for(adapters, item.session.agent), now) {
            Err(b) => {
                out.skipped.push((id, b.describe()));
                continue;
            }
            Ok((size, m)) if size != item.size || m != item.mtime_ns => {
                out.skipped.push((id, "changed since the preview (it may be in use)".into()));
                continue;
            }
            Ok(_) => {}
        }
        if bulk {
            // Processes may have started since the preview: re-assess right before removing (process list refreshed every 2 s).
            if listed.elapsed() >= std::time::Duration::from_secs(2) {
                names = guards.lister.exe_names();
                listed = std::time::Instant::now();
            }
            let act = adapter_for(adapters, item.session.agent).map(|ad| assess(ad, names.as_deref())).unwrap_or(Activity::Uncertain);
            if let Some(b) = bulk_block(item.session.agent, act, plan.agents_closed) {
                out.skipped.push((id, b.describe()));
                continue;
            }
        }
        if let Some(reg) = guards.registry {
            let live = reg.live_for_session(guards.probe, item.session.agent, &item.session.native_id, now).unwrap_or_default();
            if !live.is_empty() {
                out.skipped.push((id, Block::Active("launched by AgentTerm".into()).describe()));
                continue;
            }
        }
        let src = &item.session.source_path;
        let res = match plan.mode {
            Mode::Quarantine => quarantine(src, &batch, &item.session, now, n).map(|_| out.trash_dir = Some(batch.clone())),
            Mode::Permanent => std::fs::remove_file(src).map_err(io_err(format!("removing {}", src.display()))),
        };
        match res {
            Ok(()) => {
                // Reconcile: index rows and searchable text first, then per-session metadata.
                let _ = store.remove_path(&src.to_string_lossy());
                let _ = store.forget_metadata(&id);
                out.bytes += item.size;
                out.deleted.push(id);
            }
            Err(e) => out.failed.push((id, e.to_string())),
        }
    }
    out.by_agent = tally_by_agent(plan, &out);
    out
}

fn tally_by_agent(plan: &Plan, out: &Outcome) -> Vec<AgentTally> {
    use std::collections::HashSet;
    let deleted: HashSet<&str> = out.deleted.iter().map(String::as_str).collect();
    let failed: HashSet<&str> = out.failed.iter().map(|(i, _)| i.as_str()).collect();
    let mut v: Vec<AgentTally> = Vec::new();
    for i in &plan.items {
        let id = &i.session.internal_id;
        let slot = match v.iter().position(|t| t.agent == i.session.agent) {
            Some(p) => p,
            None => {
                v.push(AgentTally { agent: i.session.agent, deleted: 0, skipped: 0, failed: 0 });
                v.len() - 1
            }
        };
        let t = &mut v[slot];
        if deleted.contains(id.as_str()) {
            t.deleted += 1;
        } else if failed.contains(id.as_str()) {
            t.failed += 1;
        } else {
            t.skipped += 1;
        }
    }
    v
}
