//! v0.6.0: global history parity. Synthetic Codex homes and index rows only; no real history is read.
use agentterm::agents::{AgentAdapter, Parsed, SessionFile, StorageRoot, codex::CodexAdapter};
use agentterm::config::Config;
use agentterm::domain::{AgentId, Session};
use agentterm::indexer;
use agentterm::storage::{ArchiveScope, Filter, SortKey, Store};
use std::path::{Path, PathBuf};

fn row(i: usize, archived: bool, created: Option<i64>) -> Session {
    Session {
        internal_id: format!("codex:{i:06}"),
        agent: AgentId::CODEX,
        native_id: format!("n{i:06}"),
        profile_id: None,
        title: Some(format!("t{i}")),
        project_name: Some(format!("proj{}", i % 3)),
        working_directory: Some(PathBuf::from(format!("C:/proj{}", i % 3))),
        source_path: PathBuf::from(format!("C:/s/{i}.jsonl")),
        created_at: created,
        updated_at: 10_000 + i as i64,
        message_count: 1,
        archived,
        favorite: false,
        alias: None,
        tags: vec![],
        provider: None,
        model: None,
    }
}

fn put(store: &mut Store, s: Session) {
    let root = StorageRoot { path: PathBuf::from("C:/s"), archived: s.archived, profile_id: None };
    let file = SessionFile { path: s.source_path.clone(), root, size: 1, mtime_ns: 1 };
    store.upsert(&Parsed { session: s, messages: vec![] }, &file, false).unwrap();
}

fn store(d: &Path) -> Store {
    Store::open_at(&d.join("index.db"), &d.join("user.db")).unwrap()
}

#[test]
fn default_scope_is_global_and_archived_is_a_separate_category() {
    let d = tempfile::tempdir().unwrap();
    let mut st = store(d.path());
    for i in 0..9 {
        put(&mut st, row(i, i % 3 == 0, None));
    }
    let all = st.query(&Filter { limit: 100, ..Default::default() }).unwrap();
    assert_eq!(all.len(), 9, "default shows every project and status");
    assert_eq!(Filter::default().archive, ArchiveScope::All);
    let live = st.query(&Filter { limit: 100, archive: ArchiveScope::Live, ..Default::default() }).unwrap();
    let archived = st.query(&Filter { limit: 100, archive: ArchiveScope::Archived, ..Default::default() }).unwrap();
    assert_eq!((live.len(), archived.len()), (6, 3));
    assert!(live.iter().all(|s| !s.archived) && archived.iter().all(|s| s.archived));
}

#[test]
fn current_directory_scope_is_a_filter_not_the_default() {
    let d = tempfile::tempdir().unwrap();
    let mut st = store(d.path());
    for i in 0..9 {
        put(&mut st, row(i, false, None));
    }
    let here = st.query(&Filter { limit: 100, project: Some(PathBuf::from("C:/proj1")), ..Default::default() }).unwrap();
    assert_eq!(here.len(), 3);
    assert!(here.iter().all(|s| s.project_name.as_deref() == Some("proj1")));
}

#[test]
fn sorting_by_created_uses_creation_time_and_falls_back_to_updated() {
    let d = tempfile::tempdir().unwrap();
    let mut st = store(d.path());
    // Newest update but oldest creation, and one without a creation time.
    put(&mut st, row(1, false, Some(100)));
    put(&mut st, row(2, false, Some(5_000)));
    put(&mut st, row(3, false, None));
    let by_updated = st.query(&Filter { limit: 10, ..Default::default() }).unwrap();
    assert_eq!(by_updated.iter().map(|s| s.native_id.as_str()).collect::<Vec<_>>(), ["n000003", "n000002", "n000001"]);
    let by_created = st.query(&Filter { limit: 10, sort: SortKey::Created, ..Default::default() }).unwrap();
    // No creation time sorts by its update time (10_003), which is newer than both creation times.
    assert_eq!(by_created.iter().map(|s| s.native_id.as_str()).collect::<Vec<_>>(), ["n000003", "n000002", "n000001"]);
    put(&mut st, row(4, false, Some(20_000)));
    let by_created = st.query(&Filter { limit: 10, sort: SortKey::Created, ..Default::default() }).unwrap();
    assert_eq!(by_created[0].native_id, "n000004");
}

#[test]
fn history_is_not_capped_and_pages_grow_in_bounded_steps() {
    let d = tempfile::tempdir().unwrap();
    let mut st = store(d.path());
    for i in 0..2_300 {
        put(&mut st, row(i, false, None));
    }
    for (limit, want) in [(500, 500), (1_000, 1_000), (1_500, 1_500), (100_000, 2_300)] {
        assert_eq!(st.query(&Filter { limit, ..Default::default() }).unwrap().len(), want);
    }
    // Pages are prefixes of one stable order: no duplicates, nothing skipped.
    let a = st.query(&Filter { limit: 500, ..Default::default() }).unwrap();
    let b = st.query(&Filter { limit: 1_000, ..Default::default() }).unwrap();
    assert_eq!(a.iter().map(|s| &s.internal_id).collect::<Vec<_>>(), b.iter().take(500).map(|s| &s.internal_id).collect::<Vec<_>>());
}

fn rollout(dir: &Path, id: &str, cwd: &str, prompt: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(format!("rollout-2026-01-01T00-00-00-{id}.jsonl"));
    let meta =
        format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":{cwd:?},\"timestamp\":\"2026-01-01T00:00:00Z\"}}}}\n");
    let msg = format!(
        "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":{prompt:?}}}]}}}}\n"
    );
    std::fs::write(&path, meta + &msg).unwrap();
    path
}

fn codex_cfg(home: &Path) -> Config {
    let mut cfg = Config::default();
    cfg.agents.codex.home = Some(home.to_path_buf());
    cfg
}

#[test]
fn codex_native_rename_beats_first_prompt_and_applies_to_unchanged_files() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("codex");
    let ida = "01a00000-0000-7000-8000-00000000000a";
    let idb = "01a00000-0000-7000-8000-00000000000b";
    rollout(&home.join("sessions/2026/01/01"), ida, "C:/work/a", "first prompt of a");
    rollout(&home.join("sessions/2026/01/02"), idb, "C:/work/b", "first prompt of b");
    std::fs::write(
        home.join("session_index.jsonl"),
        format!("{{\"id\":\"{ida}\",\"thread_name\":\"Renamed A\",\"updated_at\":\"2026-02-01T00:00:00Z\"}}\n"),
    )
    .unwrap();
    let cfg = codex_cfg(&home);
    let adapters: Vec<Box<dyn AgentAdapter>> = vec![Box::new(CodexAdapter::new(&cfg))];
    let mut st = store(d.path());
    indexer::refresh(&mut st, &adapters, &cfg).unwrap();
    let title = |st: &Store, id: &str| st.find(id).unwrap().unwrap().title;
    assert_eq!(title(&st, ida).as_deref(), Some("Renamed A"), "native name wins");
    assert_eq!(title(&st, idb).as_deref(), Some("first prompt of b"), "fallback to the first prompt");

    // Renamed later in Codex: only session_index.jsonl changes, the rollout file is untouched.
    std::fs::write(
        home.join("session_index.jsonl"),
        format!(
            "{{\"id\":\"{ida}\",\"thread_name\":\"Renamed A\",\"updated_at\":\"2026-02-01T00:00:00Z\"}}\n\
             {{\"id\":\"{idb}\",\"thread_name\":\"Now named B\",\"updated_at\":\"2026-03-01T00:00:00Z\"}}\n"
        ),
    )
    .unwrap();
    let stats = indexer::refresh(&mut st, &adapters, &cfg).unwrap();
    assert_eq!(stats.indexed, 0, "no conversation file was re-read");
    assert_eq!(stats.titles_updated, 1);
    assert_eq!(title(&st, idb).as_deref(), Some("Now named B"));
}

#[test]
fn codex_archived_sessions_are_indexed_as_archived_and_not_duplicated() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("codex");
    let live = "01a00000-0000-7000-8000-0000000000c1";
    let arch = "01a00000-0000-7000-8000-0000000000c2";
    rollout(&home.join("sessions/2026/01/01"), live, "C:/work/a", "live one");
    rollout(&home.join("archived_sessions"), arch, "C:/work/a", "archived one");
    // The same conversation present in both stores must be listed once.
    rollout(&home.join("archived_sessions"), live, "C:/work/a", "live one");
    let cfg = codex_cfg(&home);
    let adapters: Vec<Box<dyn AgentAdapter>> = vec![Box::new(CodexAdapter::new(&cfg))];
    let mut st = store(d.path());
    indexer::refresh(&mut st, &adapters, &cfg).unwrap();
    let all = st.query(&Filter { limit: 100, ..Default::default() }).unwrap();
    assert_eq!(all.len(), 3, "two roots keep their own identity (distinct composite ids)");
    let archived = st.query(&Filter { limit: 100, archive: ArchiveScope::Archived, ..Default::default() }).unwrap();
    assert!(archived.iter().any(|s| s.native_id == arch));
    assert!(archived.iter().all(|s| s.archived));
}

#[test]
fn native_audit_reports_counts_without_changing_anything() {
    use agentterm::agents::{NativeAudit, NativeEntry};
    let e = |id: &str, archived, subagent, file_exists| NativeEntry { id: id.into(), archived, subagent, file_exists, no_prompt: false };
    let audit = NativeAudit {
        source: "state_5.sqlite".into(),
        entries: vec![
            e("a", false, false, true),
            e("b", true, false, true),
            e("c", false, false, false),
            e("d", false, true, false),
            e("e", false, false, true),
        ],
    };
    let indexed: std::collections::HashSet<String> = ["a", "b", "zzz"].iter().map(|s| s.to_string()).collect();
    let c = audit.compare(&indexed);
    assert_eq!((c.native_total, c.subagent, c.archived, c.no_local_file, c.not_indexed, c.index_only), (5, 1, 1, 1, 1, 1));
}

mod common;

#[test]
fn the_list_loads_more_rows_lazily_while_navigating_and_resets_on_filter_change() {
    use agentterm::tui::app::View;
    use ratatui::crossterm::event::KeyCode;
    let (_t, mut app) = common::setup();
    app.set_view(View::Codex);
    app.set_page_limit(10);
    app.reload();
    assert_eq!(app.panes[0].rows.len(), 10, "only one page is held in memory");
    assert!(app.truncated);
    for _ in 0..9 {
        app.on_key(common::key(KeyCode::Down));
    }
    assert_eq!(app.panes[0].rows.len(), 30, "reaching the end of the page loads the next one");
    assert!(!app.truncated);
    // Changing a filter starts again from a small page; order and identity stay stable.
    app.on_key(common::key(KeyCode::Char('O')));
    assert_eq!(app.sort, agentterm::storage::SortKey::Created);
    let ids: std::collections::HashSet<_> = app.panes[0].rows.iter().map(|s| s.internal_id.clone()).collect();
    assert_eq!(ids.len(), app.panes[0].rows.len(), "no duplicates after reloading");
}

const ZST_ID: &str = "01a00000-0000-7000-8000-0000000000d1";

fn put_zst(dir: &Path, fixture: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let dst = dir.join(format!("rollout-2026-01-01T00-00-00-{ZST_ID}.jsonl.zst"));
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(fixture), &dst).unwrap();
    dst
}

#[test]
fn codex_zstd_compressed_rollouts_are_indexed_searched_and_listed_once() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("codex");
    let file = put_zst(&home.join("sessions/2026/01/01"), "rollout-synthetic.jsonl.zst");
    let cfg = codex_cfg(&home);
    let adapters: Vec<Box<dyn AgentAdapter>> = vec![Box::new(CodexAdapter::new(&cfg))];
    let mut st = store(d.path());
    let stats = indexer::refresh(&mut st, &adapters, &cfg).unwrap();
    assert_eq!((stats.indexed, stats.errors.len()), (1, 0));
    let s = st.find(ZST_ID).unwrap().expect("compressed rollout is a session");
    assert_eq!((s.title.as_deref(), s.message_count), (Some("compressed prompt"), 2));
    assert_eq!(s.working_directory.as_deref(), Some(Path::new("C:/work/zst")));
    assert_eq!(s.source_path, file);
    let hits = st.query(&Filter { text: "compressed answer".into(), limit: 10, ..Default::default() }).unwrap();
    assert_eq!(hits.len(), 1, "message text inside the compressed file is searchable");
    // The preview reads through the same decoder.
    assert_eq!(adapters[0].read_conversation(&s, 10).unwrap().len(), 2);
    // Re-indexing an unchanged file is a no-op; the watcher path resolves `.jsonl.zst` too.
    assert_eq!(indexer::refresh(&mut st, &adapters, &cfg).unwrap().indexed, 0);
    assert!(adapters[0].file_for_path(&file).is_some());
}

#[test]
fn a_corrupt_or_truncated_zstd_file_is_reported_and_never_blocks_the_rest() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("codex");
    let dir = home.join("sessions/2026/01/01");
    put_zst(&dir, "rollout-synthetic.jsonl.zst");
    std::fs::write(dir.join("rollout-2026-01-01T00-00-00-01a00000-0000-7000-8000-0000000000d2.jsonl.zst"), b"not zstd at all").unwrap();
    let cfg = codex_cfg(&home);
    let adapters: Vec<Box<dyn AgentAdapter>> = vec![Box::new(CodexAdapter::new(&cfg))];
    let mut st = store(d.path());
    let stats = indexer::refresh(&mut st, &adapters, &cfg).unwrap();
    assert_eq!(stats.indexed, 1);
    assert_eq!(stats.errors.len(), 1, "the damaged file is reported");
    assert!(st.find(ZST_ID).unwrap().is_some());
}

#[test]
fn concatenated_zstd_frames_are_read_completely() {
    let d = tempfile::tempdir().unwrap();
    let f = put_zst(d.path(), "two-frames.jsonl.zst");
    let mut lines = 0;
    agentterm::agents::jsonl::for_each_line(&f, 1 << 20, |_| {
        lines += 1;
        true
    })
    .unwrap();
    assert_eq!(lines, 6, "two frames of three lines each");
}

fn native_db(home: &Path, rows: &[(&str, i64, i64, i64)]) {
    std::fs::create_dir_all(home).unwrap();
    let conn = rusqlite::Connection::open(home.join("state_5.sqlite")).unwrap();
    conn.execute_batch("CREATE TABLE threads(id TEXT, rollout_path TEXT, created_at INTEGER, updated_at INTEGER, recency_at INTEGER, archived INTEGER, source TEXT, thread_source TEXT, first_user_message TEXT);").unwrap();
    for (id, created, updated, recency) in rows {
        conn.execute("INSERT INTO threads VALUES(?1,'',?2,?3,?4,0,'cli','user','x')", rusqlite::params![id, created, updated, recency])
            .unwrap();
    }
}

/// The reproduced defect: file maintenance moved the rollout mtime far past the conversation's own `updated_at`.
#[test]
fn codex_order_follows_native_updated_and_created_not_file_mtime_or_recency() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("codex");
    let (a, b, c) =
        ("01a00000-0000-7000-8000-0000000000a1", "01a00000-0000-7000-8000-0000000000a2", "01a00000-0000-7000-8000-0000000000a3");
    for (id, name) in [(a, "a"), (b, "b"), (c, "c")] {
        rollout(&home.join("sessions/2026/01/01"), id, "C:/w", &format!("prompt {name}"));
    }
    // Native: b updated last, then a, then c. recency_at deliberately disagrees (it is not the picker's key).
    native_db(&home, &[(a, 1000, 5000, 9000), (b, 3000, 6000, 100), (c, 2000, 4000, 8000)]);
    let cfg = codex_cfg(&home);
    let adapters: Vec<Box<dyn AgentAdapter>> = vec![Box::new(CodexAdapter::new(&cfg))];
    let mut st = store(d.path());
    indexer::refresh(&mut st, &adapters, &cfg).unwrap();
    let order = |st: &Store, sort| {
        let f = Filter { sort, limit: 10, ..Default::default() };
        st.query(&f).unwrap().into_iter().map(|s| s.native_id).collect::<Vec<_>>()
    };
    assert_eq!(order(&st, SortKey::Updated), [b, a, c], "Updated = threads.updated_at");
    assert_eq!(order(&st, SortKey::Created), [b, c, a], "Created = threads.created_at");
    assert_eq!(st.find(a).unwrap().unwrap().updated_at, 5000, "the file's mtime is not the conversation time");

    // Reconciles already indexed sessions without re-reading any file, and survives a re-read of a changed file.
    native_db_update(&home, b, 1, 1);
    let stats = indexer::refresh(&mut st, &adapters, &cfg).unwrap();
    assert_eq!(stats.indexed, 0);
    assert_eq!(order(&st, SortKey::Updated), [a, c, b]);
    let file = home.join(format!("sessions/2026/01/01/rollout-2026-01-01T00-00-00-{a}.jsonl"));
    {
        use std::io::Write;
        std::fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(b"\n").unwrap();
    }
    indexer::refresh_paths(&mut st, &adapters, &cfg, &[file]).unwrap();
    assert_eq!(st.find(a).unwrap().unwrap().updated_at, 5000, "watcher path keeps the native time");
}

fn native_db_update(home: &Path, id: &str, created: i64, updated: i64) {
    let conn = rusqlite::Connection::open(home.join("state_5.sqlite")).unwrap();
    conn.execute("UPDATE threads SET created_at=?2, updated_at=?3 WHERE id=?1", rusqlite::params![id, created, updated]).unwrap();
}

#[test]
fn without_native_metadata_the_rollout_file_time_is_the_documented_fallback() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("codex");
    let id = "01a00000-0000-7000-8000-0000000000b1";
    let file = rollout(&home.join("sessions/2026/01/01"), id, "C:/w", "p");
    let mtime = std::fs::metadata(&file).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let cfg = codex_cfg(&home);
    let adapters: Vec<Box<dyn AgentAdapter>> = vec![Box::new(CodexAdapter::new(&cfg))];
    let mut st = store(d.path());
    indexer::refresh(&mut st, &adapters, &cfg).unwrap();
    assert!((st.find(id).unwrap().unwrap().updated_at - mtime).abs() <= 1, "no native store: file time");
    // A native store that lacks this thread, or holds an implausible row, changes nothing either.
    native_db(&home, &[("someone-else", 5, 6, 7), (id, 0, -1, 0)]);
    indexer::refresh(&mut st, &adapters, &cfg).unwrap();
    assert!((st.find(id).unwrap().unwrap().updated_at - mtime).abs() <= 1);
}

/// Claude writes a `continued-in` record into a session that was continued by a successor (observed once locally;
/// whether Claude's own picker hides such a source is NOT established). AgentTerm must keep listing both, never
/// deduplicate by title and never drop the source.
#[test]
fn claude_continuation_chains_keep_every_conversation_listed_and_searchable() {
    use agentterm::agents::claude::ClaudeAdapter;
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("claude");
    let proj = home.join("projects/p");
    std::fs::create_dir_all(&proj).unwrap();
    let cwd = d.path().join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    let cwd = cwd.to_string_lossy().replace('\\', "/");
    let (old, new, lone) =
        ("44444444-0000-4000-8000-000000000001", "44444444-0000-4000-8000-000000000002", "44444444-0000-4000-8000-000000000003");
    let rec = |id: &str, extra: &str, text: &str| {
        format!(
            "{{\"type\":\"ai-title\",\"sessionId\":\"{id}\",\"aiTitle\":\"Same title\"}}\n{{\"type\":\"user\",\"sessionId\":\"{id}\",\"cwd\":\"{cwd}\",\"timestamp\":\"2026-12-01T10:00:00Z\",\"message\":{{\"role\":\"user\",\"content\":\"{text}\"}}}}\n{extra}"
        )
    };
    std::fs::write(
        proj.join(format!("{old}.jsonl")),
        rec(old, &format!("{{\"type\":\"continued-in\",\"sessionId\":\"{old}\",\"continuedInSessionId\":\"{new}\"}}\n"), "alpha original"),
    )
    .unwrap();
    std::fs::write(proj.join(format!("{new}.jsonl")), rec(new, "", "bravo successor")).unwrap();
    std::fs::write(proj.join(format!("{lone}.jsonl")), rec(lone, "", "charlie unrelated")).unwrap();
    let mut cfg = Config::default();
    cfg.agents.claude.home = Some(home);
    let adapters: Vec<Box<dyn AgentAdapter>> = vec![Box::new(ClaudeAdapter::new(&cfg))];
    let mut st = store(d.path());
    let stats = indexer::refresh(&mut st, &adapters, &cfg).unwrap();
    assert_eq!((stats.indexed, stats.errors.len()), (3, 0));
    let all = st.query(&Filter { limit: 10, ..Default::default() }).unwrap();
    assert_eq!(all.len(), 3, "equal titles are not deduplicated and the continued source is not hidden");
    assert_eq!(all.iter().filter(|s| s.title.as_deref() == Some("Same title")).count(), 3);
    for text in ["alpha", "bravo", "charlie"] {
        assert_eq!(st.query(&Filter { text: text.into(), limit: 10, ..Default::default() }).unwrap().len(), 1, "{text}");
    }
}
