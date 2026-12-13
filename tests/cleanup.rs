//! History cleanup on isolated synthetic agent directories (never the user's real histories): preservation options,
//! complete cleanup, protection of running and unsupported agents, backups, progress, cancellation, per-agent results,
//! index reconciliation with live refreshes, and the worker that runs it all off the UI thread.
use agentterm::agents::AgentAdapter;
use agentterm::agents::claude::ClaudeAdapter;
use agentterm::agents::codex::CodexAdapter;
use agentterm::cleanup::{self, Event, Request};
use agentterm::config::Config;
use agentterm::deletion::{Block, Control, Guards, Mode, Options, Scope, build_plan_with, execute, execute_with};
use agentterm::domain::AgentId;
use agentterm::platform::AppPaths;
use agentterm::procscan::ProcessLister;
use agentterm::registry::{Probe, ProcessProbe};
use agentterm::storage::{Filter, Store};
use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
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
    Procs(Some(vec!["explorer.exe".into()]))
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

fn codex_file(root: &Path, sub: &str, i: usize, cwd: &str) -> PathBuf {
    let p = root.join(format!("codex/{sub}/rollout-x-00000000-0000-4000-8000-{i:012}.jsonl"));
    fs::create_dir_all(p.parent().unwrap()).unwrap();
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
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    let cwd = cwd.replace('\\', "\\\\");
    fs::write(
        &p,
        format!("{{\"type\":\"user\",\"cwd\":\"{cwd}\",\"message\":{{\"role\":\"user\",\"content\":\"claude question {i}\"}}}}\n{{\"type\":\"assistant\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"answer\"}}]}}}}\n"),
    )
    .unwrap();
    age(&p, 7200);
    p
}

/// Codex 1-4 (4 is archived), Claude 1-2, neighbours that must never be touched.
fn fixture() -> Fx {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().to_path_buf();
    fs::create_dir_all(root.join("projA")).unwrap();
    fs::create_dir_all(root.join("codex")).unwrap();
    fs::create_dir_all(root.join("claude")).unwrap();
    fs::write(root.join("codex/auth.json"), "{\"secret\":\"x\"}").unwrap();
    fs::write(root.join("codex/config.toml"), "model = \"m\"").unwrap();
    fs::write(root.join("claude/.credentials.json"), "{\"token\":\"x\"}").unwrap();
    fs::write(root.join("projA/main.rs"), "fn main() {}").unwrap();
    let a = root.join("projA").to_string_lossy().into_owned();
    for i in 1..=3 {
        codex_file(&root, "sessions/2026/12", i, &a);
    }
    codex_file(&root, "archived_sessions", 4, &a);
    claude_file(&root, 1, &a);
    claude_file(&root, 2, &a);
    let mut cfg = Config::default();
    cfg.agents.codex.home = Some(root.join("codex"));
    cfg.agents.claude.home = Some(root.join("claude"));
    let adapters: Vec<Box<dyn AgentAdapter>> =
        vec![Box::new(CodexAdapter::new(&cfg)), Box::new(ClaudeAdapter::new(&cfg).with_swap_profiles(vec![]))];
    let paths = AppPaths { config_file: root.join("c.toml"), data_dir: root.join("d") };
    let mut store = Store::open(&paths).unwrap();
    agentterm::indexer::refresh(&mut store, &adapters, &cfg).unwrap();
    Fx { _t: t, root, cfg, adapters, store, paths }
}

fn all(f: &Fx, agent: AgentId) -> Vec<agentterm::domain::Session> {
    f.store.query(&Filter { agent: Some(agent), limit: 100, ..Default::default() }).unwrap()
}

fn plan(f: &Fx, scope: Scope, mode: Mode, options: Options, lister: &Procs) -> agentterm::deletion::Plan {
    build_plan_with(
        &f.store,
        &f.adapters,
        &Guards { registry: None, probe: &Gone, lister, agents_closed: false },
        scope,
        mode,
        options,
        agentterm::registry::now_secs(),
    )
    .unwrap()
}

fn run(f: &mut Fx, p: &agentterm::deletion::Plan) -> agentterm::deletion::Outcome {
    execute(
        p,
        &mut f.store,
        &f.adapters,
        &Guards { registry: None, probe: &Gone, lister: &idle(), agents_closed: false },
        &f.paths,
        agentterm::registry::now_secs(),
    )
}

fn neighbours_intact(f: &Fx) {
    for n in ["codex/auth.json", "codex/config.toml", "claude/.credentials.json", "projA/main.rs"] {
        assert!(f.root.join(n).is_file(), "{n} must never be touched");
    }
    assert!(f.root.join("projA").is_dir());
}

#[test]
fn standard_cleanup_keeps_favorites_and_archived_and_reports_them() {
    let mut f = fixture();
    let codex = all(&f, AgentId::CODEX);
    assert_eq!(codex.len(), 4);
    let fav = codex.iter().find(|s| !s.archived).unwrap().internal_id.clone();
    f.store.set_favorite(&fav, true).unwrap();
    let p = plan(&f, Scope::Agent { agent: AgentId::CODEX, profile: None }, Mode::Quarantine, Options::standard(), &idle());
    let t = p.tally();
    assert_eq!((t.deletable, t.kept_favorites, t.kept_archived), (2, 1, 1), "{t:?}");
    assert!(t.bytes > 0);
    assert_eq!(p.confirmation_phrase(), "DELETE 2");
    assert!(p.items.iter().any(|i| i.block == Some(Block::KeptFavorite)) && p.items.iter().any(|i| i.block == Some(Block::KeptArchived)));
    let out = run(&mut f, &p);
    assert_eq!((out.deleted.len(), out.failed.len()), (2, 0), "{out:?}");
    let left: Vec<String> = all(&f, AgentId::CODEX).into_iter().map(|s| s.internal_id).collect();
    assert_eq!(left.len(), 2);
    assert!(left.contains(&fav), "the favorite is still indexed and on disk");
    assert_eq!(all(&f, AgentId::CLAUDE).len(), 2, "another agent is untouched");
    neighbours_intact(&f);
}

#[test]
fn complete_cleanup_includes_favorites_and_archived_needs_delete_all_and_loses_nothing_silently() {
    let mut f = fixture();
    let fav = all(&f, AgentId::CODEX).iter().find(|s| !s.archived).unwrap().internal_id.clone();
    f.store.set_favorite(&fav, true).unwrap();
    f.store.set_alias(&fav, "keep me?").unwrap();
    let p = plan(&f, Scope::Agent { agent: AgentId::CODEX, profile: None }, Mode::Quarantine, Options::complete(), &idle());
    assert_eq!(p.deletable_count(), 4, "favorites and archived are included");
    assert_eq!(p.confirmation_phrase(), "DELETE ALL");
    assert!(p.requires_typed_confirmation());
    let t = p.tally();
    assert_eq!((t.kept_favorites, t.kept_archived, t.active, t.unsupported), (0, 0, 0, 0));
    let out = run(&mut f, &p);
    assert_eq!(out.deleted.len(), 4);
    assert!(all(&f, AgentId::CODEX).is_empty());
    assert!(f.store.find(&fav).unwrap().is_none(), "the favorite's index row and its alias/favorite metadata are gone");
    assert_eq!(all(&f, AgentId::CLAUDE).len(), 2);
    neighbours_intact(&f);
}

#[test]
fn a_running_agent_blocks_its_bulk_cleanup_but_not_the_idle_agent() {
    let mut f = fixture();
    let running = Procs(Some(vec!["codex.exe".into(), "explorer.exe".into()]));
    let p = plan(&f, Scope::AllOf(vec![AgentId::CODEX, AgentId::CLAUDE]), Mode::Quarantine, Options::complete(), &running);
    let t = p.tally();
    assert_eq!((t.deletable, t.active), (2, 4), "all four Codex sessions are protected, the two Claude ones are not: {t:?}");
    let out = run(&mut f, &p);
    assert_eq!(out.deleted.len(), 2);
    assert_eq!(out.skipped.len(), 4);
    assert_eq!(all(&f, AgentId::CODEX).len(), 4, "nothing of the running agent is removed");
    assert!(all(&f, AgentId::CLAUDE).is_empty());
    // Per-agent results name both agents.
    let codex = out.by_agent.iter().find(|a| a.agent == AgentId::CODEX).unwrap();
    assert_eq!((codex.deleted, codex.skipped, codex.failed), (0, 4, 0));
}

#[test]
fn a_process_that_starts_after_the_preview_stops_the_removal_before_the_next_file() {
    let mut f = fixture();
    let p = plan(&f, Scope::Agent { agent: AgentId::CODEX, profile: None }, Mode::Quarantine, Options::complete(), &idle());
    assert_eq!(p.deletable_count(), 4);
    // Codex starts between preview and execution: the plan is revalidated immediately before each removal.
    let out = execute(
        &p,
        &mut f.store,
        &f.adapters,
        &Guards { registry: None, probe: &Gone, lister: &Procs(Some(vec!["codex.exe".into()])), agents_closed: false },
        &f.paths,
        agentterm::registry::now_secs(),
    );
    assert_eq!((out.deleted.len(), out.skipped.len()), (0, 4), "{out:?}");
    assert_eq!(all(&f, AgentId::CODEX).len(), 4);
}

#[test]
fn agents_without_deletion_support_are_reported_and_never_touched() {
    let mut f = fixture();
    // Only the Codex adapter is registered: Claude's sessions are indexed but this build cannot delete them here.
    f.adapters.truncate(1);
    let p = plan(&f, Scope::AllOf(vec![AgentId::CODEX, AgentId::CLAUDE]), Mode::Quarantine, Options::complete(), &idle());
    let t = p.tally();
    assert_eq!((t.deletable, t.unsupported), (4, 2), "{t:?}");
    let out = run(&mut f, &p);
    assert_eq!(out.deleted.len(), 4);
    assert_eq!(all(&f, AgentId::CLAUDE).len(), 2);
    assert!(f.root.join("claude/projects/p/aaaaaaaa-0000-4000-8000-000000000001.jsonl").is_file());
}

#[test]
fn backup_mode_keeps_every_removed_file_in_the_trash_with_a_manifest_and_permanent_mode_keeps_none() {
    let mut f = fixture();
    let p = plan(&f, Scope::Agent { agent: AgentId::CLAUDE, profile: None }, Mode::Quarantine, Options::standard(), &idle());
    let out = run(&mut f, &p);
    let trash = out.trash_dir.clone().expect("a trash folder");
    assert!(trash.starts_with(f.root.join("d/trash")));
    let manifest = fs::read_to_string(trash.join("manifest.jsonl")).unwrap();
    assert_eq!(manifest.lines().count(), 2);
    assert_eq!(fs::read_dir(trash.join("claude")).unwrap().count(), 2, "both copies are in the trash");
    assert!(!f.root.join("claude/projects/p/aaaaaaaa-0000-4000-8000-000000000001.jsonl").exists());
    // Permanent mode: no trash folder is created for the removal.
    let p = plan(&f, Scope::Agent { agent: AgentId::CODEX, profile: None }, Mode::Permanent, Options::complete(), &idle());
    let out = run(&mut f, &p);
    assert!(out.trash_dir.is_none());
    assert_eq!(out.deleted.len(), 4);
    assert_eq!(fs::read_dir(f.root.join("d/trash")).unwrap().count(), 1, "only the earlier backup batch exists");
    neighbours_intact(&f);
}

struct CancelAfter {
    after: usize,
    seen: Cell<usize>,
    progress: Mutex<Vec<(usize, usize)>>,
}
impl Control for CancelAfter {
    fn cancelled(&self) -> bool {
        let n = self.seen.get();
        self.seen.set(n + 1);
        n >= self.after
    }
    fn progress(&self, done: usize, total: usize) {
        self.progress.lock().unwrap().push((done, total));
    }
}

#[test]
fn cancellation_stops_between_conversations_keeps_completed_removals_and_reports_the_rest() {
    let mut f = fixture();
    let p = plan(&f, Scope::Agent { agent: AgentId::CODEX, profile: None }, Mode::Quarantine, Options::complete(), &idle());
    let ctl = CancelAfter { after: 2, seen: Cell::new(0), progress: Mutex::new(Vec::new()) };
    let out = execute_with(
        &p,
        &mut f.store,
        &f.adapters,
        &Guards { registry: None, probe: &Gone, lister: &idle(), agents_closed: false },
        &f.paths,
        agentterm::registry::now_secs(),
        &ctl,
    );
    assert!(out.cancelled);
    assert_eq!((out.deleted.len(), out.skipped.len()), (2, 2), "{out:?}");
    assert!(out.skipped.iter().all(|(_, why)| why.contains("cancelled")));
    assert!(out.summary().contains("not restored"), "{}", out.summary());
    assert_eq!(all(&f, AgentId::CODEX).len(), 2, "the index matches what is left on disk");
    assert!(!ctl.progress.lock().unwrap().is_empty(), "progress was reported");
}

#[test]
fn the_index_is_reconciled_and_a_live_refresh_neither_resurrects_nor_deletes_anything_else() {
    let mut f = fixture();
    let p = plan(&f, Scope::Agent { agent: AgentId::CODEX, profile: None }, Mode::Quarantine, Options::standard(), &idle());
    assert_eq!(p.deletable_count(), 3);
    // A new conversation appears while the cleanup is being prepared (live history): it is not in the plan.
    let a = f.root.join("projA").to_string_lossy().into_owned();
    let late = codex_file(&f.root, "sessions/2026/12", 9, &a);
    let out = run(&mut f, &p);
    assert_eq!(out.deleted.len(), 3);
    agentterm::indexer::refresh(&mut f.store, &f.adapters, &f.cfg).unwrap();
    let ids: Vec<String> = all(&f, AgentId::CODEX).into_iter().map(|s| s.native_id).collect();
    assert!(
        ids.contains(&"00000000-0000-4000-8000-000000000009".to_string()),
        "the new conversation is indexed after the refresh: {ids:?}"
    );
    assert!(late.is_file(), "and was never deleted");
    assert_eq!(ids.len(), 2, "the favorite-free archived one (kept by the standard cleanup) and the new one: {ids:?}");
    assert!(
        f.store.query(&Filter { text: "zebra1".into(), limit: 10, ..Default::default() }).unwrap().is_empty(),
        "removed text is no longer searchable"
    );
}

#[test]
fn the_worker_plans_without_modifying_anything_then_executes_and_reconciles_its_own_index_connection() {
    unsafe { std::env::set_var("AGENTTERM_TEST_PROCESSES", "explorer.exe") };
    let f = fixture();
    let (tx, rx) = mpsc::channel();
    let notify: Arc<dyn Fn(Event) + Send + Sync> = Arc::new(move |e| {
        let _ = tx.send(e);
    });
    let job = cleanup::Job::start(
        Request::Plan {
            scope: Scope::Agent { agent: AgentId::CLAUDE, profile: None },
            mode: Mode::Quarantine,
            options: Options::standard(),
            agents_closed: false,
        },
        f.paths.clone(),
        f.cfg.clone(),
        notify.clone(),
    );
    let plan = match rx.recv_timeout(Duration::from_secs(20)).unwrap() {
        Event::Planned(Ok(p)) => p,
        other => panic!(
            "unexpected {}",
            match other {
                Event::Failed(e) => e,
                _ => "event".into(),
            }
        ),
    };
    drop(job);
    assert_eq!(plan.deletable_count(), 2);
    assert_eq!(all(&f, AgentId::CLAUDE).len(), 2, "planning modifies nothing");
    let job = cleanup::Job::start(Request::Execute(plan), f.paths.clone(), f.cfg.clone(), notify);
    let out = loop {
        match rx.recv_timeout(Duration::from_secs(20)).unwrap() {
            Event::Finished(o) => break o,
            Event::Progress { .. } => {}
            _ => panic!("unexpected event"),
        }
    };
    drop(job);
    assert_eq!(out.deleted.len(), 2);
    let store = Store::open(&f.paths).unwrap();
    assert!(store.query(&Filter { agent: Some(AgentId::CLAUDE), limit: 10, ..Default::default() }).unwrap().is_empty());
    assert!(!f.root.join("claude/projects/p/aaaaaaaa-0000-4000-8000-000000000001.jsonl").exists());
    neighbours_intact(&f);
}

#[cfg(windows)]
#[test]
fn junctions_and_files_outside_the_history_roots_are_never_removed_by_a_bulk_cleanup() {
    let mut f = fixture();
    // A directory junction inside Codex's history pointing at a folder with a look-alike session and a project file.
    let outside = f.root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    let a = f.root.join("projA").to_string_lossy().into_owned();
    codex_file(&f.root, "../outside", 7, &a);
    let link = f.root.join("codex/sessions/2026/12/link");
    let ok = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J", &link.to_string_lossy(), &outside.to_string_lossy()])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !ok {
        eprintln!("junction creation unavailable; skipping");
        return;
    }
    agentterm::indexer::refresh(&mut f.store, &f.adapters, &f.cfg).unwrap();
    let p = plan(&f, Scope::Agent { agent: AgentId::CODEX, profile: None }, Mode::Quarantine, Options::complete(), &idle());
    let out = run(&mut f, &p);
    assert!(outside.join("rollout-x-00000000-0000-4000-8000-000000000007.jsonl").is_file(), "reached through a junction: never removed");
    assert!(out.deleted.iter().all(|id| f.store.find(id).unwrap().is_none()));
    neighbours_intact(&f);
}
