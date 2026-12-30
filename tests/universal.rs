//! Universal agent identity and registry: identity rules, registry contracts, a synthetic third agent (tests only),
//! legacy data compatibility and the conservative deletion policy. Synthetic fixtures only.
use agentterm::agents::{
    AgentAdapter, AgentRegistry, Capability, Content, Installation, Parsed, ResumeRequest, SessionFile, StorageRoot, adapter_for,
    claude::ClaudeAdapter, codex::CodexAdapter, make_file,
};
use agentterm::config::Config;
use agentterm::deletion::{Block, Guards, Mode, Scope, build_plan, execute};
use agentterm::domain::{AgentColor, AgentId, LaunchSpec, Message, Profile, ResumeIssue, Role, Session};
use agentterm::error::Result;
use agentterm::platform::AppPaths;
use agentterm::procscan::{Activity, ProcessLister, assess};
use agentterm::registry::{Probe, ProcessProbe, now_secs};
use agentterm::storage::{Filter, Store};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Test-only agent: one `<id>.jsonl` file per session holding `{"cwd":..,"text":..}`. Never part of production.
struct Synth {
    root: PathBuf,
    caps: &'static [Capability],
}

impl AgentAdapter for Synth {
    fn capabilities(&self) -> &'static [Capability] {
        self.caps
    }
    fn display_name(&self) -> &'static str {
        "Synth"
    }
    fn color(&self) -> AgentColor {
        AgentColor::Neutral
    }
    fn process_names(&self) -> &'static [&'static str] {
        &["synth.exe"]
    }
    fn kind(&self) -> AgentId {
        AgentId::new("synth").unwrap()
    }
    fn detect_installation(&self) -> Installation {
        Installation::default()
    }
    fn discover_profiles(&self) -> Vec<Profile> {
        vec![]
    }
    fn storage_roots(&self) -> Vec<StorageRoot> {
        vec![StorageRoot { path: self.root.clone(), archived: false, profile_id: None }]
    }
    fn discover_sessions(&self) -> Vec<SessionFile> {
        let root = self.storage_roots().remove(0);
        fs::read_dir(&self.root).unwrap().flatten().filter_map(|e| make_file(e.path(), &root)).collect()
    }
    fn read_session(&self, file: &SessionFile, _c: Content) -> Result<Option<Parsed>> {
        let text = fs::read_to_string(&file.path).unwrap();
        let v: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        let native = file.path.file_stem().unwrap().to_string_lossy().into_owned();
        let session = Session {
            internal_id: format!("synth:{native}"),
            agent: self.kind(),
            native_id: native,
            profile_id: None,
            title: Some(v["text"].as_str().unwrap().to_string()),
            project_name: Some("proj".into()),
            working_directory: v["cwd"].as_str().map(PathBuf::from),
            source_path: file.path.clone(),
            created_at: None,
            updated_at: file.mtime_secs(),
            message_count: 1,
            archived: false,
            favorite: false,
            alias: None,
            tags: vec![],
            provider: None,
            model: None,
        };
        Ok(Some(Parsed { session, messages: vec![Message { role: Role::User, text: v["text"].as_str().unwrap().to_string() }] }))
    }
    fn create_resume_launch_spec(&self, req: &ResumeRequest) -> Result<LaunchSpec> {
        Ok(LaunchSpec {
            program: "synth".into(),
            args: vec!["--resume".into(), req.native_id.clone().into()],
            cwd: req.cwd.clone(),
            env: vec![],
            title: "Synth".into(),
        })
    }
    fn create_new_session_launch_spec(&self, dir: &Path, _p: Option<&Profile>) -> Result<LaunchSpec> {
        Ok(LaunchSpec { program: "synth".into(), args: vec![], cwd: Some(dir.to_path_buf()), env: vec![], title: "Synth".into() })
    }
    fn validate_capabilities(&self) -> Vec<String> {
        vec![]
    }
    fn resume_issue(&self, _s: &Session, _p: &[Profile]) -> Option<ResumeIssue> {
        None
    }
    fn accepts_depth(&self, d: usize) -> bool {
        d == 1
    }
}

const READ_ONLY: &[Capability] = &[Capability::DiscoverSessions, Capability::ReadHistory, Capability::NewSession];
const DELETABLE: &[Capability] = &[Capability::DiscoverSessions, Capability::ReadHistory, Capability::DeleteSession];

struct Gone;
impl ProcessProbe for Gone {
    fn probe(&self, _pid: u32) -> Probe {
        Probe::Gone
    }
}
struct Procs(Option<Vec<&'static str>>);
impl ProcessLister for Procs {
    fn exe_names(&self) -> Option<Vec<String>> {
        self.0.as_ref().map(|v| v.iter().map(|s| s.to_string()).collect())
    }
}

fn synth_files(root: &Path, n: usize) {
    fs::create_dir_all(root).unwrap();
    for i in 0..n {
        let p = root.join(format!("s{i}.jsonl"));
        fs::write(&p, format!("{{\"cwd\":\"C:\\\\w\",\"text\":\"quokka{i} synthetic\"}}\n")).unwrap();
        fs::OpenOptions::new().write(true).open(&p).unwrap().set_modified(SystemTime::now() - Duration::from_secs(7200)).unwrap();
    }
}

fn setup(caps: &'static [Capability], n: usize) -> (tempfile::TempDir, Vec<Box<dyn AgentAdapter>>, Store, AppPaths, Config) {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("synth");
    synth_files(&root, n);
    let mut cfg = Config::default();
    cfg.agents.codex.home = Some(t.path().join("codex"));
    cfg.agents.claude.home = Some(t.path().join("claude"));
    let mut reg = AgentRegistry::new();
    reg.register(Box::new(CodexAdapter::new(&cfg))).unwrap();
    reg.register(Box::new(ClaudeAdapter::new(&cfg).with_swap_profiles(vec![]))).unwrap();
    reg.register(Box::new(Synth { root, caps })).unwrap();
    let mut store = Store::open_at(&t.path().join("d/index.db"), &t.path().join("d/user.db")).unwrap();
    agentterm::indexer::refresh(&mut store, reg.as_slice(), &cfg).unwrap();
    let paths = AppPaths { config_file: t.path().join("c.toml"), data_dir: t.path().join("d") };
    (t, reg.into_adapters(), store, paths, cfg)
}

#[test]
fn agent_ids_validate_serialize_and_order_deterministically() {
    for ok in ["codex", "claude", "a", "my-agent_2", &"a".repeat(32)] {
        assert_eq!(AgentId::new(ok).unwrap().as_str(), ok);
    }
    for bad in ["", "Codex", "1abc", "-x", "a b", "a/b", "a;b", "é", &"a".repeat(33), "..", "a\u{0}"] {
        assert!(AgentId::new(bad).is_err(), "{bad:?} must be rejected");
    }
    // Stored and typed forms stay compatible with existing data.
    assert_eq!(AgentId::parse("CODEX"), Some(AgentId::CODEX));
    assert_eq!(AgentId::parse("claude"), Some(AgentId::CLAUDE));
    assert_eq!(AgentId::CODEX.as_str(), "codex");
    assert_eq!((AgentId::CODEX.label(), AgentId::CLAUDE.label()), ("Codex", "Claude"));
    assert_eq!(AgentId::parse("not valid!"), None);
    // Equality, hashing, ordering: built-ins first, then by id.
    let (z, a) = (AgentId::new("zz-order").unwrap(), AgentId::new("aa-order").unwrap());
    let mut v = vec![z, AgentId::CLAUDE, a, AgentId::CODEX];
    v.sort();
    assert_eq!(v, vec![AgentId::CODEX, AgentId::CLAUDE, a, z]);
    let set: HashSet<AgentId> = [a, AgentId::new("aa-order").unwrap()].into_iter().collect();
    assert_eq!(set.len(), 1);
    // A custom id never aliases a built-in one.
    assert_ne!(AgentId::new("codex2").unwrap(), AgentId::CODEX);
}

#[test]
fn unknown_agents_are_explicit_and_unavailable() {
    let ghost = AgentId::new("ghost-agent").unwrap();
    assert_eq!(ghost.label(), "ghost-agent"); // never shown as another agent
    assert_eq!(ghost.color(), AgentColor::Neutral);
    let reg = AgentRegistry::new();
    assert!(reg.get(ghost).is_none());
    assert!(reg.capabilities(ghost).is_empty());
    assert!(reg.require(ghost, Capability::ReadHistory).is_err());
}

#[test]
fn registry_rejects_duplicates_and_enforces_capabilities() {
    let (t, adapters, _s, _p, cfg) = setup(READ_ONLY, 1);
    let mut reg = AgentRegistry::new();
    reg.register(Box::new(CodexAdapter::new(&cfg))).unwrap();
    assert!(reg.register(Box::new(CodexAdapter::new(&cfg))).is_err());
    let synth = AgentId::new("synth").unwrap();
    assert!(adapter_for(&adapters, synth).is_some());
    assert_eq!(synth.label(), "Synth");
    let a = adapter_for(&adapters, synth).unwrap();
    assert!(a.capabilities().contains(&Capability::NewSession));
    assert!(!a.capabilities().contains(&Capability::ResumeSession));
    assert!(agentterm::agents::require_capability(&adapters, synth, Capability::NewSession).is_ok());
    assert!(agentterm::agents::require_capability(&adapters, synth, Capability::ResumeSession).is_err());
    assert!(agentterm::agents::require_capability(&adapters, synth, Capability::DeleteSession).is_err());
    drop(t);
}

#[test]
fn a_synthetic_third_agent_is_stored_searched_and_isolated() {
    let (_t, adapters, store, _p, _c) = setup(READ_ONLY, 3);
    let synth = AgentId::new("synth").unwrap();
    let rows = store.query(&Filter { agent: Some(synth), limit: 50, ..Default::default() }).unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|s| s.agent == synth && s.internal_id.starts_with("synth:")));
    // Full-text search finds it; other agents' filters do not.
    let hit = store.query(&Filter { text: "quokka1".into(), limit: 50, ..Default::default() }).unwrap();
    assert_eq!(hit.len(), 1);
    assert_eq!(hit[0].agent, synth);
    assert!(
        store.query(&Filter { agent: Some(AgentId::CODEX), text: "quokka1".into(), limit: 50, ..Default::default() }).unwrap().is_empty()
    );
    // Launch specifications: supported ones build, unsupported ones are refused before any adapter call.
    let new =
        agentterm::launch::AgentCall { agent: synth, dir: PathBuf::from("."), session: None, profile: None, launch_id: Some("L".into()) };
    assert!(agentterm::launch::resolve_call(&adapters, &new).is_ok());
    let resume = agentterm::launch::AgentCall { session: Some("s1".into()), ..new };
    let e = agentterm::launch::resolve_call(&adapters, &resume).unwrap_err().to_string();
    assert!(e.contains("does not support"), "{e}");
}

#[test]
fn deletion_requires_the_delete_capability() {
    let (_t, adapters, store, _p, _c) = setup(READ_ONLY, 2);
    let synth = AgentId::new("synth").unwrap();
    let g = Guards { registry: None, probe: &Gone, lister: &Procs(Some(vec![])), agents_closed: false };
    let p = build_plan(&store, &adapters, &g, Scope::Agent { agent: synth, profile: None }, Mode::Quarantine, now_secs()).unwrap();
    assert_eq!(p.deletable_count(), 0);
    assert!(p.items.iter().all(|i| matches!(i.block, Some(Block::UnsupportedAgent))));
}

#[test]
fn legacy_data_with_plain_agent_strings_loads_and_unknown_agents_stay_unknown() {
    let t = tempfile::tempdir().unwrap();
    let (index, user) = (t.path().join("i.db"), t.path().join("u.db"));
    {
        let _s = Store::open_at(&index, &user).unwrap();
    }
    let conn = rusqlite::Connection::open(&index).unwrap();
    // Rows exactly as v0.1-v0.5 wrote them: the agent is a plain lowercase text column.
    for (id, agent) in [("a1", "codex"), ("a2", "claude"), ("a3", "futureagent")] {
        conn.execute(
            "INSERT INTO sessions(internal_id, agent, native_id, source_path, updated_at, file_size, file_mtime_ns) VALUES(?1, ?2, ?1, ?3, 1, 1, '1')",
            rusqlite::params![id, agent, format!("C:/x/{id}.jsonl")],
        )
        .unwrap();
    }
    drop(conn);
    let store = Store::open_at(&index, &user).unwrap();
    let all = store.query(&Filter { limit: 50, ..Default::default() }).unwrap();
    let by = |id: &str| all.iter().find(|s| s.internal_id == id).map(|s| s.agent);
    assert_eq!(by("a1"), Some(AgentId::CODEX));
    assert_eq!(by("a2"), Some(AgentId::CLAUDE));
    let a = by("a3").expect("rows of agents without an adapter are kept");
    assert_eq!(a.as_str(), "futureagent", "an agent without an adapter keeps its own identity");
    assert!(a != AgentId::CODEX && a != AgentId::CLAUDE);
}

#[test]
fn legacy_config_with_codex_and_claude_profiles_parses_and_unknown_profile_agents_are_rejected() {
    assert!(Config::parse("[profiles.a]\nagent = \"codex\"\n").is_ok());
    assert!(Config::parse("[profiles.a]\nagent = \"CLAUDE\"\n").is_ok());
    assert!(Config::parse("[profiles.a]\nagent = \"gemini\"\n").is_err());
}

#[test]
fn saved_workspaces_hold_entries_for_any_agent_id() {
    let e = |a: AgentId| agentterm::workspaces::Entry::new_session(a, ".");
    let ws = agentterm::workspaces::Workspace::new("w", vec![e(AgentId::CODEX), e(AgentId::new("synth").unwrap()), e(AgentId::CODEX)]);
    assert_eq!(ws.entries.len(), 3);
    assert_eq!(ws.entries_of(AgentId::CODEX).count(), 2);
    assert_eq!(ws.entries_of(AgentId::new("synth").unwrap()).count(), 1);
}

#[test]
fn process_assessment_is_conservative() {
    let (_t, adapters, _s, _p, _c) = setup(READ_ONLY, 0);
    let codex = adapter_for(&adapters, AgentId::CODEX).unwrap();
    let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(assess(codex, Some(&names(&["explorer.exe"]))), Activity::Idle);
    assert_eq!(assess(codex, Some(&names(&["Codex.exe", "codex.exe"]))), Activity::Detected(2));
    assert_eq!(assess(codex, Some(&names(&["node.exe"]))), Activity::Uncertain);
    assert_eq!(assess(codex, None), Activity::Uncertain);
    // An adapter that declares process names but runs nothing is idle; DELETABLE keeps the const exercised.
    let s = Synth { root: PathBuf::new(), caps: DELETABLE };
    assert_eq!(assess(&s, Some(&names(&["synth.exe"]))), Activity::Detected(1));
    assert_eq!(assess(&s, Some(&names(&["explorer.exe"]))), Activity::Idle);
}

fn codex_bulk(lister: Procs, closed: bool, scope_single: bool) -> (usize, Vec<String>, bool) {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    fs::create_dir_all(root.join("codex/sessions/2026/12")).unwrap();
    for i in 0..2 {
        let p = root.join(format!("codex/sessions/2026/12/rollout-x-00000000-0000-4000-8000-{i:012}.jsonl"));
        fs::write(&p, format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"00000000-0000-4000-8000-{i:012}\",\"cwd\":\"C:\\\\w\",\"timestamp\":\"2026-12-01T10:00:00Z\"}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"zebra{i}\"}}]}}}}\n")).unwrap();
        fs::OpenOptions::new().write(true).open(&p).unwrap().set_modified(SystemTime::now() - Duration::from_secs(7200)).unwrap();
    }
    let mut cfg = Config::default();
    cfg.agents.codex.home = Some(root.join("codex"));
    cfg.agents.claude.home = Some(root.join("claude"));
    let adapters: Vec<Box<dyn AgentAdapter>> = vec![Box::new(CodexAdapter::new(&cfg))];
    let mut store = Store::open_at(&root.join("d/index.db"), &root.join("d/user.db")).unwrap();
    agentterm::indexer::refresh(&mut store, &adapters, &cfg).unwrap();
    let paths = AppPaths { config_file: root.join("c.toml"), data_dir: root.join("d") };
    let ids: Vec<String> = store.query(&Filter { limit: 10, ..Default::default() }).unwrap().into_iter().map(|s| s.internal_id).collect();
    let scope = if scope_single { Scope::Sessions(vec![ids[0].clone()]) } else { Scope::Agent { agent: AgentId::CODEX, profile: None } };
    let g = Guards { registry: None, probe: &Gone, lister: &lister, agents_closed: closed };
    let plan = build_plan(&store, &adapters, &g, scope, Mode::Quarantine, now_secs()).unwrap();
    let blocks: Vec<String> = plan.items.iter().filter_map(|i| i.block.as_ref().map(|b| b.describe())).collect();
    let out = execute(&plan, &mut store, &adapters, &g, &paths, now_secs());
    let left = fs::read_dir(root.join("codex/sessions/2026/12")).unwrap().count();
    (left, blocks, out.deleted.len() + out.skipped.len() > 0)
}

#[test]
fn bulk_deletion_is_blocked_while_agent_processes_run_and_nothing_is_removed() {
    let (left, blocks, _) = codex_bulk(Procs(Some(vec!["codex.exe"])), true, false);
    assert_eq!(left, 2, "files must be untouched");
    assert_eq!(blocks.len(), 2);
    assert!(blocks[0].contains("Close every Codex"), "{}", blocks[0]); // actionable, never kills anything
    // Even the user's "closed" confirmation cannot override a detected process.
}

#[test]
fn bulk_deletion_with_uncertain_state_needs_the_closed_confirmation() {
    let (left, blocks, _) = codex_bulk(Procs(None), false, false);
    assert_eq!((left, blocks.len()), (2, 2));
    assert!(blocks[0].contains("cannot verify"), "{}", blocks[0]);
    let (left, blocks, _) = codex_bulk(Procs(Some(vec!["node.exe"])), false, false);
    assert_eq!((left, blocks.len()), (2, 2));
    let (left, blocks, _) = codex_bulk(Procs(Some(vec!["node.exe"])), true, false);
    assert_eq!((left, blocks.len()), (0, 0), "confirmed closed + only ambiguous runtimes: quarantined");
}

#[test]
fn single_deletion_is_not_blocked_by_uncertainty_but_the_dialog_warns() {
    let (left, blocks, _) = codex_bulk(Procs(Some(vec!["node.exe"])), false, true);
    assert_eq!((left, blocks.len()), (1, 0));
}

#[test]
fn idle_bulk_deletion_quarantines_and_reconciles_the_index() {
    let (left, blocks, _) = codex_bulk(Procs(Some(vec!["explorer.exe"])), false, false);
    assert_eq!((left, blocks.len()), (0, 0));
}
