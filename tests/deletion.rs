//! Safe history deletion on isolated synthetic agent directories (never the user's real histories).
use agentterm::agents::AgentAdapter;
use agentterm::agents::claude::ClaudeAdapter;
use agentterm::agents::codex::CodexAdapter;
use agentterm::config::Config;
use agentterm::deletion::{Block, Guards, Mode, Scope, build_plan, execute};
use agentterm::domain::AgentId;
use agentterm::platform::AppPaths;
use agentterm::procscan::ProcessLister;
use agentterm::registry::{Launch, Probe, ProcessProbe, Registry, now_secs};
use agentterm::storage::{Filter, Store};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

struct Gone;
impl ProcessProbe for Gone {
    fn probe(&self, _pid: u32) -> Probe {
        Probe::Gone
    }
}

struct Procs(Option<Vec<String>>);
impl ProcessLister for Procs {
    fn exe_names(&self) -> Option<Vec<String>> {
        self.0.clone()
    }
}

fn idle() -> Procs {
    Procs(Some(vec!["explorer.exe".into(), "code.exe".into()]))
}

struct Fx {
    _t: tempfile::TempDir,
    root: PathBuf,
    cfg: Config,
    adapters: Vec<Box<dyn AgentAdapter>>,
    store: Store,
    paths: AppPaths,
}

fn age(p: &Path, secs: u64) {
    let f = fs::OpenOptions::new().write(true).open(p).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(secs)).unwrap();
}

fn codex_file(root: &Path, i: usize, cwd: &str) -> PathBuf {
    let p = root.join(format!("codex/sessions/2026/12/rollout-x-00000000-0000-4000-8000-{i:012}.jsonl"));
    let cwd = cwd.replace('\\', "\\\\");
    fs::write(
        &p,
        format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"00000000-0000-4000-8000-{i:012}\",\"cwd\":\"{cwd}\",\"timestamp\":\"2026-12-01T10:00:00Z\"}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"zebra{i} topic\"}}]}}}}\n"),
    )
    .unwrap();
    age(&p, 7200);
    p
}

fn claude_file(root: &Path, i: usize, cwd: &str) -> PathBuf {
    let p = root.join(format!("claude/projects/p/aaaaaaaa-0000-4000-8000-{i:012}.jsonl"));
    let cwd = cwd.replace('\\', "\\\\");
    fs::write(
        &p,
        format!("{{\"type\":\"user\",\"cwd\":\"{cwd}\",\"message\":{{\"role\":\"user\",\"content\":\"claude question {i}\"}}}}\n{{\"type\":\"assistant\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"answer\"}}]}}}}\n"),
    )
    .unwrap();
    age(&p, 7200);
    p
}

fn fixture() -> Fx {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().to_path_buf();
    fs::create_dir_all(root.join("codex/sessions/2026/12")).unwrap();
    fs::create_dir_all(root.join("claude/projects/p")).unwrap();
    fs::create_dir_all(root.join("projA")).unwrap();
    fs::create_dir_all(root.join("projB")).unwrap();
    // Neighbours that must never be touched.
    fs::write(root.join("codex/auth.json"), "{\"secret\":\"x\"}").unwrap();
    fs::write(root.join("codex/config.toml"), "model = \"m\"").unwrap();
    fs::write(root.join("codex/history.jsonl"), "{\"text\":\"prompt\"}\n").unwrap();
    fs::write(root.join("claude/.credentials.json"), "{\"token\":\"x\"}").unwrap();
    fs::write(root.join("claude/settings.json"), "{}").unwrap();
    let (a, b) = (root.join("projA").to_string_lossy().into_owned(), root.join("projB").to_string_lossy().into_owned());
    codex_file(&root, 1, &a);
    codex_file(&root, 2, &a);
    codex_file(&root, 3, &b);
    claude_file(&root, 1, &a);
    let mut cfg = Config::default();
    cfg.agents.codex.home = Some(root.join("codex"));
    cfg.agents.claude.home = Some(root.join("claude"));
    let adapters: Vec<Box<dyn AgentAdapter>> =
        vec![Box::new(CodexAdapter::new(&cfg)), Box::new(ClaudeAdapter::new(&cfg).with_swap_profiles(vec![]))];
    let mut store = Store::open_at(&root.join("d/index.db"), &root.join("d/user.db")).unwrap();
    agentterm::indexer::refresh(&mut store, &adapters, &cfg).unwrap();
    let paths = AppPaths { config_file: root.join("c.toml"), data_dir: root.join("d") };
    Fx { _t: t, root, cfg, adapters, store, paths }
}

fn ids(f: &Fx, agent: AgentId) -> Vec<String> {
    f.store.query(&Filter { agent: Some(agent), limit: 100, ..Default::default() }).unwrap().into_iter().map(|s| s.internal_id).collect()
}

fn plan(f: &Fx, scope: Scope, mode: Mode) -> agentterm::deletion::Plan {
    build_plan(
        &f.store,
        &f.adapters,
        &Guards { registry: None, probe: &Gone, lister: &idle(), agents_closed: false },
        scope,
        mode,
        now_secs(),
    )
    .unwrap()
}

fn untouched(f: &Fx) {
    for p in ["codex/auth.json", "codex/config.toml", "codex/history.jsonl", "claude/.credentials.json", "claude/settings.json"] {
        assert!(f.root.join(p).is_file(), "{p} must be preserved");
    }
}

#[test]
fn preview_and_cancel_change_nothing() {
    let f = fixture();
    let id = ids(&f, AgentId::CODEX)[0].clone();
    let p = plan(&f, Scope::Sessions(vec![id]), Mode::Quarantine);
    assert_eq!((p.deletable_count(), p.recoverable(), p.requires_typed_confirmation()), (1, true, false));
    drop(p); // cancelled: the default
    assert_eq!(ids(&f, AgentId::CODEX).len(), 3);
    assert!(fs::read_dir(f.root.join("codex/sessions/2026/12")).unwrap().count() == 3);
}

#[test]
fn single_deletion_quarantines_the_file_reconciles_the_index_and_keeps_neighbours() {
    let mut f = fixture();
    let s = f.store.query(&Filter { text: "zebra2".into(), limit: 10, ..Default::default() }).unwrap();
    assert_eq!(s.len(), 1);
    f.store.set_favorite(&s[0].internal_id, true).unwrap();
    let p = plan(&f, Scope::Sessions(vec![s[0].internal_id.clone()]), Mode::Quarantine);
    let out = execute(
        &p,
        &mut f.store,
        &f.adapters,
        &Guards { registry: None, probe: &Gone, lister: &idle(), agents_closed: false },
        &f.paths,
        now_secs(),
    );
    assert_eq!((out.deleted.len(), out.failed.len(), out.skipped.len()), (1, 0, 0), "{out:?}");
    assert!(!s[0].source_path.exists(), "original removed");
    let trash = out.trash_dir.unwrap();
    assert!(
        trash.join("manifest.jsonl").is_file() && fs::read_dir(trash.join("codex")).unwrap().count() == 1,
        "recoverable copy + manifest"
    );
    assert!(f.store.find(&s[0].internal_id).unwrap().is_none());
    assert!(
        f.store.query(&Filter { text: "zebra2".into(), limit: 10, ..Default::default() }).unwrap().is_empty(),
        "search index reconciled"
    );
    assert_eq!(ids(&f, AgentId::CODEX).len(), 2, "unrelated sessions stay");
    untouched(&f);
}

#[test]
fn permanent_deletion_removes_the_file_without_a_copy() {
    let mut f = fixture();
    let id = ids(&f, AgentId::CLAUDE)[0].clone();
    let p = plan(&f, Scope::Sessions(vec![id.clone()]), Mode::Permanent);
    let out = execute(
        &p,
        &mut f.store,
        &f.adapters,
        &Guards { registry: None, probe: &Gone, lister: &idle(), agents_closed: false },
        &f.paths,
        now_secs(),
    );
    assert_eq!(out.deleted, vec![id]);
    assert!(out.trash_dir.is_none() && !f.paths.data_dir.join("trash").exists());
    assert!(ids(&f, AgentId::CLAUDE).is_empty());
    untouched(&f);
}

#[test]
fn project_agent_and_all_scopes_select_exactly_their_sessions_and_need_typed_confirmation() {
    let f = fixture();
    let a = plan(&f, Scope::Project(f.root.join("projA")), Mode::Quarantine);
    assert_eq!(a.deletable_count(), 3, "two Codex + one Claude in project A");
    assert!(a.requires_typed_confirmation() && a.confirmation_phrase() == "DELETE 3");
    let c = plan(&f, Scope::Agent { agent: AgentId::CODEX, profile: None }, Mode::Quarantine);
    assert_eq!(c.deletable_count(), 3);
    let all = plan(&f, Scope::AllOf(vec![AgentId::CODEX, AgentId::CLAUDE]), Mode::Permanent);
    assert_eq!(all.deletable_count(), 4);
    let none = plan(&f, Scope::Agent { agent: AgentId::CODEX, profile: Some("nope".into()) }, Mode::Quarantine);
    assert_eq!(none.deletable_count(), 0, "profile scope never spills into other profiles");
}

#[test]
fn recently_modified_and_launched_sessions_are_refused() {
    let mut f = fixture();
    let s = f.store.query(&Filter { text: "zebra1".into(), limit: 10, ..Default::default() }).unwrap().remove(0);
    age(&s.source_path, 5); // touched seconds ago: activity is uncertain, so it counts as active
    let p = plan(&f, Scope::Sessions(vec![s.internal_id.clone()]), Mode::Permanent);
    assert_eq!(p.items[0].block, Some(Block::RecentlyModified));
    age(&s.source_path, 7200);
    // A session AgentTerm launched and that is still starting/running.
    let reg = Registry::open(&f.paths).unwrap();
    reg.insert(&Launch::starting("L1".into(), s.agent, Path::new("."), Some(s.native_id.clone()), None, now_secs())).unwrap();
    let g = Guards { registry: Some(&reg), probe: &Gone, lister: &idle(), agents_closed: false };
    let p = build_plan(&f.store, &f.adapters, &g, Scope::Sessions(vec![s.internal_id.clone()]), Mode::Permanent, now_secs()).unwrap();
    assert!(matches!(p.items[0].block, Some(Block::Active(_))), "{:?}", p.items[0].block);
    let out = execute(&p, &mut f.store, &f.adapters, &g, &f.paths, now_secs());
    assert_eq!((out.deleted.len(), out.skipped.len()), (0, 1));
    assert!(s.source_path.exists());
}

#[test]
fn a_file_changed_after_the_preview_is_skipped() {
    let mut f = fixture();
    let id = ids(&f, AgentId::CODEX)[0].clone();
    let p = plan(&f, Scope::Sessions(vec![id.clone()]), Mode::Permanent);
    let path = f.store.find(&id).unwrap().unwrap().source_path;
    let mut body = fs::read_to_string(&path).unwrap();
    body.push_str("{\"type\":\"event\"}\n");
    fs::write(&path, body).unwrap();
    age(&path, 7200);
    let out = execute(
        &p,
        &mut f.store,
        &f.adapters,
        &Guards { registry: None, probe: &Gone, lister: &idle(), agents_closed: false },
        &f.paths,
        now_secs(),
    );
    assert!(out.deleted.is_empty() && out.skipped[0].1.contains("changed since the preview"), "{out:?}");
    assert!(path.exists());
}

#[test]
fn paths_outside_the_history_roots_and_junctions_are_never_deleted() {
    let mut f = fixture();
    // A record whose indexed path points outside every history root (stale or tampered index).
    let outside = f.root.join("projA/precious.jsonl");
    fs::write(&outside, "{}\n").unwrap();
    age(&outside, 7200);
    let mut s = f.store.query(&Filter { limit: 1, ..Default::default() }).unwrap().remove(0);
    s.internal_id = "codex:outside".into();
    s.native_id = "outside".into();
    s.source_path = outside.clone();
    let file = agentterm::agents::SessionFile {
        path: outside.clone(),
        root: agentterm::agents::StorageRoot { path: f.root.join("codex"), archived: false, profile_id: None },
        size: 3,
        mtime_ns: 1,
    };
    f.store.upsert(&agentterm::agents::Parsed { session: s.clone(), messages: vec![] }, &file, false).unwrap();
    let p = plan(&f, Scope::Sessions(vec!["codex:outside".into()]), Mode::Permanent);
    assert_eq!(p.items[0].block, Some(Block::OutsideRoot));
    // Traversal spelled inside the root still resolves outside it.
    let sneaky = f.root.join("codex/sessions/../../projA/precious.jsonl");
    s.internal_id = "codex:sneaky".into();
    s.native_id = "sneaky".into();
    s.source_path = sneaky.clone();
    let file = agentterm::agents::SessionFile { path: sneaky, ..file };
    f.store.upsert(&agentterm::agents::Parsed { session: s.clone(), messages: vec![] }, &file, false).unwrap();
    let p = plan(&f, Scope::Sessions(vec!["codex:sneaky".into()]), Mode::Permanent);
    assert!(p.items[0].block.is_some(), "{:?}", p.items[0].block);
    // Directory junction below the root that leads outside.
    #[cfg(windows)]
    {
        let link = f.root.join("codex/sessions/2026/jn");
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(f.root.join("projA"))
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if ok {
            let via = link.join("precious.jsonl");
            s.internal_id = "codex:junction".into();
            s.native_id = "junction".into();
            s.source_path = via.clone();
            let file = agentterm::agents::SessionFile { path: via, ..file };
            f.store.upsert(&agentterm::agents::Parsed { session: s, messages: vec![] }, &file, false).unwrap();
            let p = plan(&f, Scope::Sessions(vec!["codex:junction".into()]), Mode::Permanent);
            assert!(matches!(p.items[0].block, Some(Block::LinkOrReparse | Block::OutsideRoot)), "{:?}", p.items[0].block);
            let _ = fs::remove_dir(&link); // removes the junction only
        }
    }
    let all: Vec<String> = ["codex:outside", "codex:sneaky"].iter().map(|s| s.to_string()).collect();
    let p = plan(&f, Scope::Sessions(all), Mode::Permanent);
    let out = execute(
        &p,
        &mut f.store,
        &f.adapters,
        &Guards { registry: None, probe: &Gone, lister: &idle(), agents_closed: false },
        &f.paths,
        now_secs(),
    );
    assert!(out.deleted.is_empty() && outside.exists(), "{out:?}");
}

#[test]
fn partial_failures_are_reported_separately_and_do_not_stop_the_rest() {
    let mut f = fixture();
    let blocked = f.store.query(&Filter { text: "zebra3".into(), limit: 10, ..Default::default() }).unwrap().remove(0);
    // An exclusive handle (as a running agent could hold) makes removal fail on Windows.
    #[cfg(windows)]
    let _lock = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new().read(true).share_mode(0).open(&blocked.source_path).unwrap()
    };
    let p = plan(&f, Scope::Agent { agent: AgentId::CODEX, profile: None }, Mode::Permanent);
    let out = execute(
        &p,
        &mut f.store,
        &f.adapters,
        &Guards { registry: None, probe: &Gone, lister: &idle(), agents_closed: false },
        &f.paths,
        now_secs(),
    );
    if cfg!(windows) {
        assert_eq!((out.deleted.len(), out.failed.len()), (2, 1), "{out:?}");
    }
    assert!(
        !cfg!(windows) || blocked.source_path.exists() && f.store.find(&blocked.internal_id).unwrap().is_some(),
        "a failed file stays indexed"
    );
    untouched(&f);
}

#[test]
fn saved_workspace_references_become_unavailable_after_deletion() {
    use agentterm::workspaces::{Entry, SlotStatus, Workspace, check_workspace};
    let mut f = fixture();
    let s = f.store.query(&Filter { agent: Some(AgentId::CODEX), limit: 1, ..Default::default() }).unwrap().remove(0);
    let ws = Workspace::new(
        "w",
        vec![Entry {
            agent: AgentId::CODEX,
            session: Some(s.native_id.clone()),
            dir: f.root.join("projA").to_string_lossy().into_owned(),
            profile: None,
            provider: None,
            model: None,
        }],
    );
    let ready = |f: &Fx| matches!(check_workspace(&ws, &f.store, &f.adapters, &[])[0].1, SlotStatus::Ready { .. });
    assert!(ready(&f));
    let p = plan(&f, Scope::Sessions(vec![s.internal_id.clone()]), Mode::Quarantine);
    execute(
        &p,
        &mut f.store,
        &f.adapters,
        &Guards { registry: None, probe: &Gone, lister: &idle(), agents_closed: false },
        &f.paths,
        now_secs(),
    );
    assert!(matches!(check_workspace(&ws, &f.store, &f.adapters, &[])[0].1, SlotStatus::MissingSession(_)));
    let _ = &f.cfg;
}

#[test]
fn identical_native_ids_in_different_agents_stay_separate() {
    let f = fixture();
    // Both agents may reuse a native id; plans are keyed by the composite internal id, so deleting one is exact.
    let codex = ids(&f, AgentId::CODEX);
    let claude = ids(&f, AgentId::CLAUDE);
    assert!(codex.iter().all(|c| claude.iter().all(|k| c != k)));
    let p = plan(&f, Scope::Sessions(vec![claude[0].clone()]), Mode::Quarantine);
    assert!(p.items.iter().all(|i| i.session.agent == AgentId::CLAUDE));
}
