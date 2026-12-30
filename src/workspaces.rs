//! Persistent named workspaces: an ordered list of typed entries, each an existing session (by native id) or a
//! new-session spec for any registered agent. Only ids, directories, profile ids and the optional provider/model the
//! agent recorded are stored, never conversation text, so clearing indexed content does not touch this file.
//!
//! File versions: 1 = the legacy two fixed slots (Codex, Claude); 2 = ordered `entries`. Version 1 is migrated on load
//! (the original is kept as `workspaces.json.v1.bak`) and written back as version 2. A workspace that cannot be
//! interpreted is preserved verbatim and rewritten untouched, never dropped.
use crate::agents::{AgentAdapter, Capability, adapter_for};
use crate::domain::{AgentId, Profile, ResumeIssue};
use crate::error::{Error, Result, io_err};
use crate::launch::AgentCall;
use crate::profiles::{Compat, launch_compat};
use crate::registry::{new_launch_id, now_secs};
use crate::sanitize::one_line;
use crate::storage::Store;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub const MAX_WORKSPACES: usize = 200;
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
pub const MAX_NAME: usize = 80;
/// Defensive bound on one stored workspace (the model itself has no agent or size limit).
pub const MAX_ENTRIES: usize = 64;
const MAX_DIR: usize = 1024;
const FILE_VERSION: u32 = 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    /// Panes in columns (two: left/right; three: three columns; four: 2x2 grid).
    #[default]
    Side,
    /// Panes in rows (two: top/bottom; three: three rows; four: 2x2 grid).
    Stacked,
}

impl Layout {
    pub fn label(self) -> &'static str {
        match self {
            Layout::Side => "side by side",
            Layout::Stacked => "stacked",
        }
    }
    pub fn toggle(self) -> Layout {
        match self {
            Layout::Side => Layout::Stacked,
            Layout::Stacked => Layout::Side,
        }
    }
}

/// One launch specification in a workspace.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub agent: AgentId,
    /// Native session id to resume; `None` starts a new session.
    #[serde(default)]
    pub session: Option<String>,
    pub dir: String,
    #[serde(default)]
    pub profile: Option<String>,
    /// Metadata exactly as the agent recorded it (display only; never used to launch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl Entry {
    pub fn new_session(agent: AgentId, dir: &str) -> Entry {
        Entry { agent, session: None, dir: dir.to_string(), profile: None, provider: None, model: None }
    }
    /// An entry resuming `s`, in its original directory when that still exists (else `fallback`).
    pub fn from_session(s: &crate::domain::Session, fallback: &str) -> Entry {
        let dir = s
            .working_directory
            .clone()
            .filter(|d| d.is_dir())
            .map(|d| d.to_string_lossy().into_owned())
            .unwrap_or_else(|| fallback.to_string());
        Entry {
            agent: s.agent,
            session: Some(s.native_id.clone()),
            dir,
            profile: None,
            provider: s.provider.clone(),
            model: s.model.clone(),
        }
    }
    /// Composite identity of the session this entry resumes (agent + native id); `None` for a new session.
    pub fn identity(&self) -> Option<(AgentId, &str)> {
        self.session.as_deref().map(|id| (self.agent, id))
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Workspace {
    pub id: String,
    pub name: String,
    pub created: i64,
    pub updated: i64,
    #[serde(default)]
    pub layout: Layout,
    #[serde(default)]
    pub entries: Vec<Entry>,
}

/// Version 1 shape: two fixed optional slots.
#[derive(Deserialize)]
struct LegacySlot {
    session: Option<String>,
    dir: String,
    profile: Option<String>,
}

#[derive(Deserialize)]
struct LegacyWorkspace {
    id: String,
    name: String,
    created: i64,
    updated: i64,
    #[serde(default)]
    layout: Layout,
    codex: Option<LegacySlot>,
    claude: Option<LegacySlot>,
}

impl From<LegacyWorkspace> for Workspace {
    fn from(l: LegacyWorkspace) -> Workspace {
        let conv = |agent, s: Option<LegacySlot>| {
            s.map(|s| Entry { agent, session: s.session, dir: s.dir, profile: s.profile, provider: None, model: None })
        };
        let entries = [conv(AgentId::CODEX, l.codex), conv(AgentId::CLAUDE, l.claude)].into_iter().flatten().collect();
        Workspace { id: l.id, name: l.name, created: l.created, updated: l.updated, layout: l.layout, entries }
    }
}

impl Workspace {
    pub fn new(name: &str, entries: Vec<Entry>) -> Workspace {
        let now = now_secs();
        Workspace { id: new_launch_id(), name: clean_name(name), created: now, updated: now, layout: Layout::Side, entries }
    }
    /// Entries of one agent, in order.
    pub fn entries_of(&self, a: AgentId) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(move |e| e.agent == a)
    }
    /// True when two entries would resume the same existing session.
    pub fn has_duplicate_session(&self) -> bool {
        self.entries
            .iter()
            .enumerate()
            .any(|(i, e)| e.identity().is_some_and(|id| self.entries[..i].iter().any(|o| o.identity() == Some(id))))
    }
}

pub fn clean_name(s: &str) -> String {
    let n = one_line(s, MAX_NAME);
    if n.is_empty() { "Untitled workspace".into() } else { n }
}

#[derive(Serialize, Deserialize)]
struct FileData {
    version: u32,
    workspaces: Vec<Value>,
}

pub struct WorkspaceStore {
    path: PathBuf,
    pub items: Vec<Workspace>,
    /// Workspaces this version could not interpret; written back unchanged.
    preserved: Vec<Value>,
    /// Set when the stored file was unreadable and has been set aside, or entries were preserved.
    pub warning: Option<String>,
}

fn sanitize(mut w: Workspace) -> Workspace {
    w.name = clean_name(&w.name);
    w.id = w.id.chars().filter(|c| c.is_ascii_alphanumeric()).take(32).collect();
    if w.id.is_empty() {
        w.id = new_launch_id();
    }
    for s in &mut w.entries {
        s.dir = s.dir.chars().filter(|c| !c.is_control()).take(MAX_DIR).collect();
        s.session = s.session.take().filter(|id| crate::agents::valid_native_id(id));
        s.profile = s.profile.take().map(|p| one_line(&p, 64)).filter(|p| !p.is_empty());
        s.provider = s.provider.take().map(|p| one_line(&p, 100)).filter(|p| !p.is_empty());
        s.model = s.model.take().map(|p| one_line(&p, 100)).filter(|p| !p.is_empty());
    }
    w
}

fn parse_workspace(version: u32, v: &Value) -> Option<Workspace> {
    let w = if version == 1 {
        serde_json::from_value::<LegacyWorkspace>(v.clone()).ok()?.into()
    } else {
        serde_json::from_value::<Workspace>(v.clone()).ok()?
    };
    (w.entries.len() <= MAX_ENTRIES).then(|| sanitize(w))
}

impl WorkspaceStore {
    pub fn path_for(paths: &crate::platform::AppPaths) -> PathBuf {
        paths.data_dir.join("workspaces.json")
    }

    /// Loads the file. Anything unreadable, oversized or malformed is renamed aside and reported; startup never fails.
    pub fn load(path: &Path) -> WorkspaceStore {
        let mut store = WorkspaceStore { path: path.to_path_buf(), items: Vec::new(), preserved: Vec::new(), warning: None };
        let md = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(_) => return store,
        };
        let parsed = if md.len() > MAX_FILE_BYTES {
            Err("file is larger than 1 MiB".to_string())
        } else {
            std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|t| {
                serde_json::from_str::<FileData>(&t)
                    .map_err(|e| e.to_string())
                    .and_then(|d| if matches!(d.version, 1 | 2) { Ok(d) } else { Err(format!("unsupported version {}", d.version)) })
            })
        };
        match parsed {
            Ok(d) => {
                for v in d.workspaces.iter().take(MAX_WORKSPACES) {
                    match parse_workspace(d.version, v) {
                        Some(w) => store.items.push(w),
                        None => store.preserved.push(v.clone()),
                    }
                }
                if !store.preserved.is_empty() {
                    store.warning = Some(format!(
                        "{} saved workspace(s) could not be read by this version and are kept unchanged in the file.",
                        store.preserved.len()
                    ));
                }
                if d.version == 1 {
                    // Keep the original once, then rewrite in the current format.
                    let bak = path.with_extension("json.v1.bak");
                    if !bak.exists() {
                        let _ = std::fs::copy(path, &bak);
                    }
                    let _ = store.save();
                }
            }
            Err(e) => {
                let aside = path.with_extension(format!("corrupt-{}", now_secs()));
                let moved = std::fs::rename(path, &aside).is_ok();
                store.warning = Some(format!(
                    "Saved workspaces could not be read ({}); {}",
                    one_line(&e, 80),
                    if moved { "the file was kept aside and the list started empty." } else { "the list started empty." }
                ));
            }
        }
        store
    }

    pub fn save(&self) -> Result<()> {
        if let Some(d) = self.path.parent() {
            std::fs::create_dir_all(d).map_err(io_err(format!("creating {}", d.display())))?;
        }
        let mut all: Vec<Value> = self.items.iter().filter_map(|w| serde_json::to_value(w).ok()).collect();
        all.extend(self.preserved.iter().cloned());
        let data = FileData { version: FILE_VERSION, workspaces: all };
        let text = serde_json::to_string_pretty(&data).map_err(|e| Error::Invalid(e.to_string()))?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, text).map_err(io_err(format!("writing {}", tmp.display())))?;
        std::fs::rename(&tmp, &self.path).map_err(io_err(format!("replacing {}", self.path.display())))
    }

    pub fn add(&mut self, w: Workspace) -> Result<String> {
        if self.items.len() >= MAX_WORKSPACES {
            return Err(Error::Invalid(format!("at most {MAX_WORKSPACES} workspaces can be saved")));
        }
        if w.entries.len() > MAX_ENTRIES {
            return Err(Error::Invalid(format!("a workspace holds at most {MAX_ENTRIES} entries")));
        }
        let id = w.id.clone();
        self.items.insert(0, sanitize(w));
        self.save()?;
        Ok(id)
    }

    pub fn update(&mut self, mut w: Workspace) -> Result<()> {
        if w.entries.len() > MAX_ENTRIES {
            return Err(Error::Invalid(format!("a workspace holds at most {MAX_ENTRIES} entries")));
        }
        w.updated = now_secs();
        if let Some(slot) = self.items.iter_mut().find(|x| x.id == w.id) {
            *slot = sanitize(w);
        }
        self.save()
    }

    pub fn rename(&mut self, id: &str, name: &str) -> Result<()> {
        if let Some(w) = self.items.iter().find(|w| w.id == id).cloned() {
            self.update(Workspace { name: clean_name(name), ..w })?;
        }
        Ok(())
    }

    pub fn duplicate(&mut self, id: &str, name: &str) -> Result<Option<String>> {
        let Some(src) = self.items.iter().find(|w| w.id == id).cloned() else { return Ok(None) };
        let now = now_secs();
        let copy = Workspace { id: new_launch_id(), name: clean_name(name), created: now, updated: now, ..src };
        self.add(copy).map(Some)
    }

    /// Removes only the saved workspace record; sessions and agent files are untouched.
    pub fn delete(&mut self, id: &str) -> Result<()> {
        self.items.retain(|w| w.id != id);
        self.save()
    }

    pub fn get(&self, id: &str) -> Option<&Workspace> {
        self.items.iter().find(|w| w.id == id)
    }
}

/// Result of validating one entry before launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotStatus {
    Ready {
        note: Option<String>,
    },
    /// The saved session is no longer in the index (deleted, renamed or not yet indexed).
    MissingSession(String),
    MissingDir(String),
    Blocked(String),
}

impl SlotStatus {
    pub fn is_ready(&self) -> bool {
        matches!(self, SlotStatus::Ready { .. })
    }
    pub fn describe(&self) -> String {
        match self {
            SlotStatus::Ready { note: None } => "ready".into(),
            SlotStatus::Ready { note: Some(n) } => format!("ready · {n}"),
            SlotStatus::MissingSession(id) => format!("session {} is not in the index", one_line(id, 40)),
            SlotStatus::MissingDir(d) => format!("directory does not exist: {}", one_line(d, 80)),
            SlotStatus::Blocked(r) => r.clone(),
        }
    }
}

/// Validates an entry and, when launchable, builds its call. Never launches anything.
pub fn check_slot(
    spec: &Entry,
    store: &Store,
    adapters: &[Box<dyn AgentAdapter>],
    profiles: &[Profile],
) -> (SlotStatus, Option<AgentCall>) {
    let agent = spec.agent;
    let dir = PathBuf::from(spec.dir.trim());
    let fail = |s| (s, None);
    let Some(adapter) = adapter_for(adapters, agent) else {
        return fail(SlotStatus::Blocked(format!("{} is not available (not installed or not supported by this version)", agent.label())));
    };
    let cap = if spec.session.is_some() { Capability::ResumeSession } else { Capability::NewSession };
    if !adapter.capabilities().contains(&cap) {
        return fail(SlotStatus::Blocked(format!(
            "{} cannot {} sessions",
            agent.label(),
            if spec.session.is_some() { "resume" } else { "start new" }
        )));
    }
    if !adapter.launch_enabled() {
        return fail(SlotStatus::Blocked(format!("{} is disabled in AgentTerm (Agents view: press e to enable it)", agent.label())));
    }
    if dir.as_os_str().is_empty() || !dir.is_dir() {
        return fail(SlotStatus::MissingDir(spec.dir.clone()));
    }
    let chosen = match &spec.profile {
        Some(id) => match profiles.iter().find(|p| &p.id == id && p.agent == agent) {
            Some(p) => Some(p.clone()),
            None => return fail(SlotStatus::Blocked(format!("profile '{}' is not configured", one_line(id, 40)))),
        },
        None => None,
    };
    let mut note = None;
    let mut profile = chosen.as_ref().map(|p| p.id.clone());
    if let Some(native) = &spec.session {
        let session = match store.find_native(agent, native, Some(&dir)) {
            Ok(Some(s)) => s,
            _ => return fail(SlotStatus::MissingSession(native.clone())),
        };
        match adapter.resume_issue(&session, profiles) {
            Some(i @ (ResumeIssue::ArchivedSession | ResumeIssue::ProfileMismatch { .. } | ResumeIssue::UnknownOwnership { .. })) => {
                return fail(SlotStatus::Blocked(crate::tui::app::describe_issue(&i)));
            }
            // A saved, existing directory was chosen explicitly; the original may be gone.
            Some(ResumeIssue::MissingDirectory(_) | ResumeIssue::UnknownDirectory) | None => {}
        }
        if session.working_directory.as_deref().map(crate::projects::path_key) != Some(crate::projects::path_key(&dir)) {
            note = Some("resume compatibility unknown: directory differs from the session's original".to_string());
        }
        match &chosen {
            Some(p) => match launch_compat(session.profile_id.as_deref(), p, profiles) {
                Compat::Block(r) => return fail(SlotStatus::Blocked(r)),
                Compat::Warn(r) => note = Some(r),
                Compat::Ok => {}
            },
            None => {
                profile = session
                    .profile_id
                    .as_ref()
                    .and_then(|id| profiles.iter().find(|p| &p.id == id && p.config_dir.is_some()))
                    .map(|p| p.id.clone())
            }
        }
    }
    let call = AgentCall { launch_id: None, agent, dir, session: spec.session.clone(), profile };
    (SlotStatus::Ready { note }, Some(call))
}

/// Validates every entry of a workspace, in order. A second entry resuming an already listed session is blocked.
pub fn check_workspace(
    w: &Workspace,
    store: &Store,
    adapters: &[Box<dyn AgentAdapter>],
    profiles: &[Profile],
) -> Vec<(AgentId, SlotStatus, Option<AgentCall>)> {
    w.entries
        .iter()
        .enumerate()
        .map(|(i, e)| {
            if e.identity().is_some_and(|id| w.entries[..i].iter().any(|o| o.identity() == Some(id))) {
                return (e.agent, SlotStatus::Blocked("the same session is already in this workspace".into()), None);
            }
            let (st, c) = check_slot(e, store, adapters, profiles);
            (e.agent, st, c)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(a: AgentId, dir: &str) -> Entry {
        Entry::new_session(a, dir)
    }

    fn resume(a: AgentId, id: &str, dir: &str) -> Entry {
        Entry { session: Some(id.into()), ..Entry::new_session(a, dir) }
    }

    #[test]
    fn round_trip_crud_and_atomic_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("workspaces.json");
        let mut s = WorkspaceStore::load(&p);
        assert!(s.items.is_empty() && s.warning.is_none());
        let g = AgentId::new("gemini").unwrap();
        let id = s
            .add(Workspace::new(
                "  My\u{1b}[31m space\n ",
                vec![spec(AgentId::CODEX, r"C:\a"), spec(AgentId::CLAUDE, r"C:\b"), spec(g, r"C:\c")],
            ))
            .unwrap();
        assert_eq!(s.get(&id).unwrap().name, "My[31m space");
        s.rename(&id, "Renamed").unwrap();
        let copy = s.duplicate(&id, "Renamed (copy)").unwrap().unwrap();
        assert_ne!(copy, id);
        let mut w = s.get(&id).unwrap().clone();
        w.layout = Layout::Stacked;
        w.entries.remove(1);
        s.update(w).unwrap();
        let again = WorkspaceStore::load(&p);
        assert_eq!(again.items.len(), 2);
        let w = again.get(&id).unwrap();
        assert_eq!((w.name.as_str(), w.layout, w.entries.len()), ("Renamed", Layout::Stacked, 2));
        assert_eq!(w.entries.iter().map(|e| e.agent).collect::<Vec<_>>(), [AgentId::CODEX, g], "order is kept");
        assert!(!p.with_extension("json.tmp").exists());
        s.delete(&id).unwrap();
        assert_eq!(WorkspaceStore::load(&p).items.len(), 1);
    }

    #[test]
    fn legacy_two_slot_files_migrate_in_order_keeping_every_field_and_a_backup() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("workspaces.json");
        let json = r#"{"version":1,"workspaces":[
          {"id":"abc","name":"Daily","created":5,"updated":6,"layout":"stacked",
           "codex":{"session":"00000000-0000-4000-8000-000000000001","dir":"C:\\a","profile":"work"},
           "claude":{"session":null,"dir":"C:\\b","profile":null}},
          {"id":"def","name":"Only claude","created":7,"updated":8,"codex":null,"claude":{"session":null,"dir":"C:\\c","profile":null}}]}"#;
        std::fs::write(&p, json).unwrap();
        let s = WorkspaceStore::load(&p);
        assert!(s.warning.is_none());
        let w = s.get("abc").unwrap();
        assert_eq!((w.name.as_str(), w.created, w.updated, w.layout), ("Daily", 5, 6, Layout::Stacked));
        assert_eq!(w.entries.len(), 2);
        assert_eq!(
            (w.entries[0].agent, w.entries[0].dir.as_str(), w.entries[0].profile.as_deref()),
            (AgentId::CODEX, r"C:\a", Some("work"))
        );
        assert_eq!(w.entries[0].session.as_deref(), Some("00000000-0000-4000-8000-000000000001"));
        assert_eq!((w.entries[1].agent, w.entries[1].session.clone()), (AgentId::CLAUDE, None));
        assert_eq!(s.get("def").unwrap().entries.len(), 1);
        // Rewritten as version 2; the original stays as a backup.
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("\"version\": 2") && text.contains("entries") && !text.contains("\"codex\": {"), "{text}");
        let bak = std::fs::read_to_string(p.with_extension("json.v1.bak")).unwrap();
        assert_eq!(bak, json);
        // Loading the rewritten file gives the same workspaces.
        assert_eq!(WorkspaceStore::load(&p).items, s.items);
    }

    #[test]
    fn workspaces_this_version_cannot_read_are_preserved_not_dropped() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("workspaces.json");
        let json = r#"{"version":2,"workspaces":[
          {"id":"ok1","name":"Fine","created":1,"updated":1,"layout":"side","entries":[{"agent":"codex","dir":"C:\\a"}]},
          {"id":"bad","name":"Future","created":1,"updated":1,"layout":"side","entries":[{"agent":"Not Valid!","dir":"C:\\a","future":true}]}]}"#;
        std::fs::write(&p, json).unwrap();
        let mut s = WorkspaceStore::load(&p);
        assert_eq!(s.items.len(), 1);
        assert!(s.warning.as_deref().unwrap().contains("kept unchanged"));
        s.rename("ok1", "Renamed").unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("Not Valid!") && text.contains("Future"), "the unreadable workspace survives a save: {text}");
    }

    #[test]
    fn entries_of_unregistered_agents_are_kept_and_blocked_not_discarded() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("workspaces.json");
        let json = r#"{"version":2,"workspaces":[{"id":"w","name":"W","created":1,"updated":1,"layout":"side","entries":[{"agent":"someday","dir":"C:\\a"}]}]}"#;
        std::fs::write(&p, json).unwrap();
        let s = WorkspaceStore::load(&p);
        assert_eq!(s.items[0].entries[0].agent.as_str(), "someday");
        let t = tempfile::tempdir().unwrap();
        let store = Store::open_at(&t.path().join("i.db"), &t.path().join("u.db")).unwrap();
        let (st, call) = check_slot(&s.items[0].entries[0], &store, &[], &[]);
        assert!(matches!(&st, SlotStatus::Blocked(m) if m.contains("not available")), "{st:?}");
        assert!(call.is_none());
    }

    #[test]
    fn duplicate_sessions_are_detected_by_agent_and_native_id() {
        let id = "00000000-0000-4000-8000-000000000001";
        let g = AgentId::new("gemini").unwrap();
        let w = Workspace::new("w", vec![resume(AgentId::CODEX, id, "a"), resume(AgentId::CODEX, id, "b")]);
        assert!(w.has_duplicate_session());
        let w = Workspace::new(
            "w",
            vec![resume(AgentId::CODEX, id, "a"), resume(g, id, "a"), spec(AgentId::CODEX, "a"), spec(AgentId::CODEX, "a")],
        );
        assert!(!w.has_duplicate_session(), "same native id under another agent, and repeated new sessions, are distinct");
    }

    #[test]
    fn corrupt_oversized_and_unknown_version_files_are_set_aside() {
        for (i, content) in [b"{not json".to_vec(), vec![b' '; (MAX_FILE_BYTES + 1) as usize], br#"{"version":9,"workspaces":[]}"#.to_vec()]
            .into_iter()
            .enumerate()
        {
            let d = tempfile::tempdir().unwrap();
            let p = d.path().join("workspaces.json");
            std::fs::write(&p, content).unwrap();
            let s = WorkspaceStore::load(&p);
            assert!(s.items.is_empty(), "case {i}");
            assert!(s.warning.is_some(), "case {i}");
            assert!(!p.exists(), "case {i}: corrupt file moved aside, not deleted");
            assert!(std::fs::read_dir(d.path()).unwrap().flatten().any(|f| f.file_name().to_string_lossy().contains("corrupt")));
        }
    }

    #[test]
    fn hostile_fields_are_sanitized_on_load() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("workspaces.json");
        let json = r#"{"version":1,"workspaces":[{"id":"../../x y","name":"\u001b[2Jbad","created":0,"updated":0,"codex":{"session":"--evil flag","dir":"C:\\a\u0007b","profile":null},"claude":null}]}"#;
        std::fs::write(&p, json).unwrap();
        let s = WorkspaceStore::load(&p);
        let w = &s.items[0];
        assert_eq!(w.id, "xy");
        assert!(!w.name.contains('\u{1b}'));
        let c = &w.entries[0];
        assert!(c.session.is_none(), "invalid native id dropped");
        assert!(!c.dir.contains('\u{7}'));
    }

    #[test]
    fn count_is_bounded() {
        let d = tempfile::tempdir().unwrap();
        let mut s = WorkspaceStore::load(&d.path().join("w.json"));
        for i in 0..MAX_WORKSPACES {
            s.add(Workspace::new(&format!("w{i}"), Vec::new())).unwrap();
        }
        assert!(s.add(Workspace::new("one too many", Vec::new())).is_err());
        let many = (0..=MAX_ENTRIES).map(|_| spec(AgentId::CODEX, "a")).collect();
        let mut s = WorkspaceStore::load(&d.path().join("w2.json"));
        assert!(s.add(Workspace::new("big", many)).is_err());
    }
}
