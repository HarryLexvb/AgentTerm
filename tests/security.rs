//! Security-oriented checks for the v0.2.0 surface: live sync, registry, workspaces and launch arguments.
use agentterm::agents::build_adapters;
use agentterm::config::Config;
use agentterm::domain::AgentId;
use agentterm::indexer;
use agentterm::platform::AppPaths;
use agentterm::registry::{Launch, Registry, now_secs};
use agentterm::storage::{Filter, Store};
use agentterm::workspaces::{Entry, Workspace, WorkspaceStore};
use std::fs;
use std::path::Path;

fn env() -> (tempfile::TempDir, Config, AppPaths) {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    fs::create_dir_all(r.join("codex/sessions/2026/12")).unwrap();
    fs::create_dir_all(r.join("claude/projects")).unwrap();
    let mut cfg = Config::default();
    cfg.agents.codex.home = Some(r.join("codex"));
    cfg.agents.claude.home = Some(r.join("claude"));
    let paths = AppPaths { config_file: r.join("c.toml"), data_dir: r.join("data") };
    (tmp, cfg, paths)
}

fn codex_file(root: &Path, n: usize, text: &str) -> std::path::PathBuf {
    let id = format!("00000000-0000-4000-8000-{n:012}");
    let p = root.join(format!("codex/sessions/2026/12/rollout-x-{id}.jsonl"));
    fs::write(
        &p,
        format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":\"C:/x\",\"timestamp\":\"2026-12-01T10:00:00Z\"}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"ordinary title\"}}]}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":\"{text}\"}}]}}}}\n"),
    )
    .unwrap();
    p
}

#[test]
fn live_path_indexing_respects_metadata_only_and_never_stores_text() {
    let (t, mut cfg, paths) = env();
    cfg.metadata_only = true;
    let p = codex_file(t.path(), 1, "secretphrase");
    let mut store = Store::open(&paths).unwrap();
    indexer::refresh_paths(&mut store, &build_adapters(&cfg), &cfg, &[p]).unwrap();
    assert_eq!(store.indexed_message_count().unwrap(), 0);
    assert!(store.query(&Filter { text: "secretphrase".into(), limit: 10, ..Default::default() }).unwrap().is_empty());
    assert_eq!(store.counts().unwrap().0, 1, "metadata is still indexed");
}

#[test]
fn clear_content_removes_every_searchable_copy_after_live_indexing() {
    let (t, cfg, paths) = env();
    let p = codex_file(t.path(), 2, "secretphrase");
    let mut store = Store::open(&paths).unwrap();
    indexer::refresh_paths(&mut store, &build_adapters(&cfg), &cfg, &[p]).unwrap();
    assert_eq!(store.query(&Filter { text: "secretphrase".into(), limit: 10, ..Default::default() }).unwrap().len(), 1);
    store.clear_content().unwrap();
    assert_eq!(store.indexed_message_count().unwrap(), 0);
    assert!(store.query(&Filter { text: "secretphrase".into(), limit: 10, ..Default::default() }).unwrap().is_empty());
    // Workspaces and the registry hold ids and directories only; nothing from message text can reach them.
    let ws = fs::read_to_string(WorkspaceStore::path_for(&paths)).unwrap_or_default();
    assert!(!ws.contains("secretphrase"));
}

#[test]
fn path_events_outside_the_history_roots_or_through_links_are_ignored() {
    let (t, cfg, paths) = env();
    let outside = t.path().join("elsewhere.jsonl");
    fs::write(&outside, "{}\n").unwrap();
    let traversal = t.path().join("codex/sessions/../../elsewhere.jsonl");
    let mut store = Store::open(&paths).unwrap();
    indexer::refresh_paths(&mut store, &build_adapters(&cfg), &cfg, &[outside, traversal]).unwrap();
    assert_eq!(store.counts().unwrap(), (0, 0));
    // A symlinked session file must never be followed (creating links needs privilege on Windows; skip if denied).
    let real = codex_file(t.path(), 3, "linked");
    let link = t.path().join("codex/sessions/2026/12/rollout-link-00000000-0000-4000-8000-000000000099.jsonl");
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(&real, &link).is_ok();
    #[cfg(not(windows))]
    let made = std::os::unix::fs::symlink(&real, &link).is_ok();
    fs::remove_file(&real).unwrap();
    if made {
        indexer::refresh_paths(&mut store, &build_adapters(&cfg), &cfg, &[link]).unwrap();
        assert_eq!(store.counts().unwrap(), (0, 0), "links are not followed");
    }
}

#[test]
fn registry_survives_concurrent_writers_and_never_stores_environment() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("registry.db");
    let first = Registry::open_at(&db).unwrap();
    drop(first);
    let handles: Vec<_> = (0..8)
        .map(|t| {
            let db = db.clone();
            std::thread::spawn(move || {
                let r = Registry::open_at(&db).unwrap();
                for i in 0..25 {
                    let id = format!("{:08x}{:08x}", t, i);
                    r.insert(&Launch::starting(id.clone(), AgentId::CODEX, Path::new(r"C:\p"), None, None, now_secs())).unwrap();
                    r.agent_started(&id, 1000 + i as u32, 5).unwrap();
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let r = Registry::open_at(&db).unwrap();
    assert_eq!(r.count().unwrap(), 200);
    let bytes = fs::read(&db).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("CODEX_HOME"), "no environment or credentials are persisted");
}

#[test]
fn workspace_names_and_dirs_cannot_inject_terminal_escapes() {
    let tmp = tempfile::tempdir().unwrap();
    let mut s = WorkspaceStore::load(&tmp.path().join("w.json"));
    let w =
        Workspace::new("\u{1b}[2J\u{1b}]0;evil\u{7}name", vec![Entry::new_session(agentterm::domain::AgentId::CODEX, "C:/a\u{1b}[31m")]);
    let id = s.add(w).unwrap();
    let again = WorkspaceStore::load(&tmp.path().join("w.json"));
    let w = again.get(&id).unwrap();
    assert!(!w.name.contains('\u{1b}') && !w.name.contains('\u{7}'));
    assert!(!w.entries[0].dir.contains('\u{1b}'));
}
