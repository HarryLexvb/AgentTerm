//! Live-sync behavior: incremental path indexing and the watcher worker, using synthetic histories only.
use agentterm::agents::{AgentAdapter, build_adapters};
use agentterm::config::Config;
use agentterm::indexer;
use agentterm::platform::AppPaths;
use agentterm::storage::{Filter, Store};
use agentterm::sync::{self, SyncState};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

struct Env {
    _tmp: tempfile::TempDir,
    codex: PathBuf,
    cfg: Config,
    paths: AppPaths,
}

fn env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path().to_path_buf();
    let (codex, claude) = (r.join("codex"), r.join("claude"));
    fs::create_dir_all(codex.join("sessions/2026/12")).unwrap();
    fs::create_dir_all(claude.join("projects")).unwrap();
    let mut cfg = Config::default();
    cfg.agents.codex.home = Some(codex.clone());
    cfg.agents.claude.home = Some(claude);
    cfg.sync.debounce_ms = 100;
    let paths = AppPaths { config_file: r.join("c.toml"), data_dir: r.join("data") };
    fs::create_dir_all(&paths.data_dir).unwrap();
    Env { _tmp: tmp, codex, cfg, paths }
}

fn write_session(e: &Env, n: usize, text: &str) -> PathBuf {
    let p = e.codex.join(format!("sessions/2026/12/rollout-x-00000000-0000-4000-8000-{n:012}.jsonl"));
    let cwd = e.codex.parent().unwrap().to_string_lossy().replace('\\', "\\\\");
    fs::write(
        &p,
        format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"00000000-0000-4000-8000-{n:012}\",\"cwd\":\"{cwd}\",\"timestamp\":\"2026-12-01T10:00:00Z\"}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"{text}\"}}]}}}}\n"),
    )
    .unwrap();
    p
}

fn total(e: &Env) -> usize {
    Store::open(&e.paths).unwrap().query(&Filter { limit: 10_000, ..Default::default() }).unwrap().len()
}

fn adapters(e: &Env) -> Vec<Box<dyn AgentAdapter>> {
    build_adapters(&e.cfg)
}

fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting for: {what}");
}

#[test]
fn refresh_paths_indexes_updates_and_removes_only_given_paths() {
    let e = env();
    let a = write_session(&e, 1, "alpha one");
    let b = write_session(&e, 2, "beta two");
    let mut store = Store::open(&e.paths).unwrap();
    let s = indexer::refresh_paths(&mut store, &adapters(&e), &e.cfg, std::slice::from_ref(&a)).unwrap();
    assert_eq!((s.indexed, total(&e)), (1, 1), "only the named file is indexed");
    let s = indexer::refresh_paths(&mut store, &adapters(&e), &e.cfg, std::slice::from_ref(&a)).unwrap();
    assert_eq!((s.indexed, s.unchanged), (0, 1));
    // A directory event expands to the files below it.
    indexer::refresh_paths(&mut store, &adapters(&e), &e.cfg, &[e.codex.join("sessions")]).unwrap();
    assert_eq!(total(&e), 2);
    fs::remove_file(&b).unwrap();
    let s = indexer::refresh_paths(&mut store, &adapters(&e), &e.cfg, &[b]).unwrap();
    assert_eq!((s.removed, total(&e)), (1, 1));
    // A removed directory drops everything below it.
    fs::remove_dir_all(e.codex.join("sessions/2026")).unwrap();
    indexer::refresh_paths(&mut store, &adapters(&e), &e.cfg, &[e.codex.join("sessions/2026")]).unwrap();
    assert_eq!(total(&e), 0);
}

#[test]
fn refresh_paths_ignores_foreign_files_and_bad_content() {
    let e = env();
    let junk = e.codex.join("sessions/2026/12/notes.txt");
    fs::write(&junk, "x").unwrap();
    let outside = e._tmp.path().join("stray.jsonl");
    fs::write(&outside, "{}\n").unwrap();
    let bad = e.codex.join("sessions/2026/12/rollout-bad.jsonl");
    fs::write(&bad, "{not json\n").unwrap();
    let mut store = Store::open(&e.paths).unwrap();
    let s = indexer::refresh_paths(&mut store, &adapters(&e), &e.cfg, &[junk, outside, bad]).unwrap();
    assert_eq!(s.indexed, 0);
    assert_eq!(total(&e), 0);
}

#[test]
fn watcher_indexes_new_changed_and_deleted_files() {
    let e = env();
    let (tx, rx) = mpsc::channel();
    let mut h = sync::start(e.paths.clone(), e.cfg.clone(), move |s| {
        let _ = tx.send(s);
    });
    let p = write_session(&e, 7, "live one");
    wait_for("new file indexed", || total(&e) == 1);
    fs::OpenOptions::new().append(true).open(&p).unwrap();
    write_session(&e, 7, "live one changed text");
    wait_for("changed file reindexed", || {
        Store::open(&e.paths).unwrap().query(&Filter { text: "changed".into(), limit: 10, ..Default::default() }).unwrap().len() == 1
    });
    fs::remove_file(&p).unwrap();
    wait_for("deleted file removed", || total(&e) == 0);
    let states: Vec<SyncState> = rx.try_iter().collect();
    assert!(states.contains(&SyncState::Live));
    assert!(states.iter().any(|s| matches!(s, SyncState::Updated { .. })));
    h.shutdown();
}

#[test]
fn event_flood_ends_consistent_and_bounded() {
    let e = env();
    let (tx, _rx) = mpsc::channel();
    let mut h = sync::start(e.paths.clone(), e.cfg.clone(), move |s| {
        let _ = tx.send(s);
    });
    for n in 0..300 {
        write_session(&e, n, "flood");
    }
    wait_for("all flood files indexed", || total(&e) == 300);
    h.shutdown();
}

#[test]
fn pause_defers_updates_and_resume_catches_up() {
    let e = env();
    let (tx, rx) = mpsc::channel();
    let mut h = sync::start(e.paths.clone(), e.cfg.clone(), move |s| {
        let _ = tx.send(s);
    });
    wait_for("live", || rx.try_iter().any(|s| s == SyncState::Live));
    h.set_paused(true);
    wait_for("paused", || rx.try_iter().any(|s| s == SyncState::Paused));
    write_session(&e, 1, "while paused");
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(total(&e), 0, "nothing is indexed while paused");
    h.set_paused(false);
    wait_for("catch-up after resume", || total(&e) == 1);
    h.shutdown();
}

#[test]
fn missing_history_directories_report_unavailable_and_manual_refresh_still_works() {
    let e = env();
    let mut cfg = e.cfg.clone();
    cfg.agents.codex.home = Some(e._tmp.path().join("nope-codex"));
    cfg.agents.claude.home = Some(e._tmp.path().join("nope-claude"));
    let (tx, rx) = mpsc::channel();
    let mut h = sync::start(e.paths.clone(), cfg.clone(), move |s| {
        let _ = tx.send(s);
    });
    let first = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(matches!(first, SyncState::Unavailable(_)), "{first:?}");
    h.shutdown();
    let mut store = Store::open(&e.paths).unwrap();
    assert!(indexer::refresh(&mut store, &build_adapters(&cfg), &cfg).is_ok());
}

#[test]
fn shutdown_is_prompt_and_idempotent() {
    let e = env();
    let (tx, _rx) = mpsc::channel();
    let mut h = sync::start(e.paths.clone(), e.cfg.clone(), move |s| {
        let _ = tx.send(s);
    });
    let t = Instant::now();
    h.shutdown();
    h.shutdown();
    assert!(t.elapsed() < Duration::from_secs(3), "shutdown took {:?}", t.elapsed());
    let _ = Path::new("");
}

fn count_text(e: &Env, text: &str) -> usize {
    Store::open(&e.paths).unwrap().query(&Filter { text: text.into(), limit: 10, ..Default::default() }).unwrap().len()
}

#[test]
fn ordinary_events_never_trigger_a_full_refresh() {
    let e = env();
    let mut h = sync::start(e.paths.clone(), e.cfg.clone(), |_| {});
    std::thread::sleep(Duration::from_millis(300));
    let base = h.full_refreshes();
    let p = write_session(&e, 1, "alpha");
    wait_for("created", || total(&e) == 1);
    write_session(&e, 1, "alpha beta");
    wait_for("rewritten", || count_text(&e, "beta") == 1);
    fs::remove_file(&p).unwrap();
    wait_for("removed", || total(&e) == 0);
    assert_eq!(h.full_refreshes(), base, "create, change and delete are handled per path, not by rescanning everything");
    h.shutdown();
}

#[test]
fn appends_partial_lines_and_atomic_replacement_converge() {
    use std::io::Write;
    let e = env();
    let mut h = sync::start(e.paths.clone(), e.cfg.clone(), |_| {});
    let p = write_session(&e, 2, "first");
    wait_for("created", || total(&e) == 1);
    // Append a message whose JSON line is still incomplete: the session must stay indexed and consistent.
    let mut f = fs::OpenOptions::new().append(true).open(&p).unwrap();
    f.write_all(b"{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_te")
        .unwrap();
    f.flush().unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(total(&e), 1, "a partial trailing line neither drops nor duplicates the session");
    // The writer finishes the line.
    f.write_all(b"xt\",\"text\":\"completed-line\"}]}}\n").unwrap();
    f.flush().unwrap();
    drop(f);
    wait_for("completed line indexed", || count_text(&e, "completed-line") == 1);
    // Atomic replace (write temp, rename over) as editors and some agents do.
    let tmp = p.with_extension("tmp-replace");
    let cwd = e.codex.parent().unwrap().to_string_lossy().replace('\\', "\\\\");
    fs::write(&tmp, format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"00000000-0000-4000-8000-000000000002\",\"cwd\":\"{cwd}\",\"timestamp\":\"2026-12-01T10:00:00Z\"}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"replaced-body\"}}]}}}}\n")).unwrap();
    fs::rename(&tmp, &p).unwrap();
    wait_for("replacement indexed", || count_text(&e, "replaced-body") == 1);
    assert_eq!(total(&e), 1);
    // Renaming the file away is a removal of that path.
    let moved = p.with_extension("moved");
    fs::rename(&p, &moved).unwrap();
    wait_for("rename-away removes the entry", || total(&e) == 0);
    h.shutdown();
}

#[test]
fn live_monitoring_survives_root_deletion_and_recreation_without_restart_or_manual_refresh() {
    let e = env();
    let mut h = sync::start(e.paths.clone(), e.cfg.clone(), |_| {});
    write_session(&e, 3, "before-dir-removal");
    wait_for("created", || total(&e) == 1);
    let watched = h.watched_roots();
    assert!(watched >= 1);
    fs::remove_dir_all(e.codex.join("sessions")).unwrap();
    wait_for("root drop is noticed", || h.watched_roots() < watched);
    fs::create_dir_all(e.codex.join("sessions/2026/12")).unwrap();
    wait_for("root is watched again", || h.watched_roots() == watched);
    // No h.rescan() here: the watcher itself must recover.
    write_session(&e, 4, "after-dir-recreation");
    wait_for("files in the recreated root are indexed live", || count_text(&e, "after-dir-recreation") == 1);
    // A later change in the recreated tree keeps flowing, and no registration was duplicated.
    write_session(&e, 4, "after-dir-recreation second-edit");
    wait_for("second edit indexed", || count_text(&e, "second-edit") == 1);
    assert_eq!(h.watched_roots(), watched, "re-registration is idempotent");
    h.shutdown();
}

#[test]
fn a_root_that_does_not_exist_yet_is_picked_up_when_it_appears() {
    let e = env();
    fs::remove_dir_all(e.codex.join("sessions")).unwrap();
    fs::remove_dir_all(e.codex.parent().unwrap().join("claude/projects")).unwrap();
    let states = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = states.clone();
    let mut h = sync::start(e.paths.clone(), e.cfg.clone(), move |s| sink.lock().unwrap().push(s));
    wait_for("reported unavailable", || states.lock().unwrap().iter().any(|s| matches!(s, SyncState::Unavailable(_))));
    assert_eq!(h.watched_roots(), 0);
    fs::create_dir_all(e.codex.join("sessions/2026/12")).unwrap();
    write_session(&e, 8, "late-root");
    wait_for("late root watched and indexed", || count_text(&e, "late-root") == 1);
    assert!(states.lock().unwrap().contains(&SyncState::Live), "state returns to Live");
    h.shutdown();
}

#[test]
fn renaming_a_root_away_and_back_is_recovered() {
    let e = env();
    let mut h = sync::start(e.paths.clone(), e.cfg.clone(), |_| {});
    let root = e.codex.join("sessions");
    let away = e.codex.join("sessions-away");
    write_session(&e, 5, "first-life");
    wait_for("created", || total(&e) == 1);
    let watched = h.watched_roots();
    fs::rename(&root, &away).unwrap();
    wait_for("rename-away noticed", || h.watched_roots() < watched);
    fs::rename(&away, &root).unwrap();
    wait_for("rename-back noticed", || h.watched_roots() == watched);
    write_session(&e, 6, "second-life");
    wait_for("new file after rename-back indexed", || count_text(&e, "second-life") == 1);
    assert_eq!(total(&e), 2);
    h.shutdown();
}

#[test]
fn unrelated_siblings_of_a_root_never_reach_the_worker() {
    let e = env();
    let mut h = sync::start(e.paths.clone(), e.cfg.clone(), |_| {});
    std::thread::sleep(Duration::from_millis(300));
    let base = h.full_refreshes();
    for i in 0..200 {
        fs::write(e.codex.join(format!("unrelated-{i}.log")), "noise").unwrap();
    }
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(h.full_refreshes(), base, "sibling noise in the parent directory neither floods nor forces rescans");
    assert_eq!(total(&e), 0);
    h.shutdown();
}

#[test]
fn archived_move_marks_the_session_archived_without_duplicating_it() {
    let e = env();
    let p = write_session(&e, 5, "to-archive");
    let mut s = Store::open(&e.paths).unwrap();
    indexer::refresh(&mut s, &adapters(&e), &e.cfg).unwrap();
    drop(s);
    let arch = e.codex.join("archived_sessions");
    fs::create_dir_all(&arch).unwrap();
    let mut h = sync::start(e.paths.clone(), e.cfg.clone(), |_| {});
    fs::rename(&p, arch.join(p.file_name().unwrap())).unwrap();
    wait_for("session reported archived", || {
        Store::open(&e.paths).unwrap().query(&Filter { limit: 10, ..Default::default() }).unwrap().iter().any(|s| s.archived)
    });
    assert_eq!(total(&e), 1, "moved, not duplicated");
    h.shutdown();
}
