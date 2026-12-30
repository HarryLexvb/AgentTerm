//! Regression tests for defects found in the v0.2.1 engineering audit.
use agentterm::agents::{Parsed, SessionFile, StorageRoot};
use agentterm::domain::{AgentId, Session};
use agentterm::storage::{Filter, Store};
use std::path::PathBuf;

fn session(i: usize) -> Session {
    Session {
        internal_id: format!("codex:{i:08x}"),
        agent: AgentId::CODEX,
        native_id: format!("native-{i:08x}"),
        profile_id: None,
        title: Some(format!("session {i}")),
        project_name: Some("p".into()),
        working_directory: Some(PathBuf::from("C:/p")),
        source_path: PathBuf::from(format!("C:/s/{i}.jsonl")),
        created_at: None,
        // Larger i = newer, so id 0 is the oldest session of all.
        updated_at: 1_000 + i as i64,
        message_count: 1,
        archived: false,
        favorite: false,
        alias: None,
        tags: vec![],
        provider: None,
        model: None,
    }
}

#[test]
fn find_resolves_sessions_older_than_the_5000_most_recent() {
    let d = tempfile::tempdir().unwrap();
    let mut store = Store::open_at(&d.path().join("index.db"), &d.path().join("user.db")).unwrap();
    let root = StorageRoot { path: PathBuf::from("C:/s"), archived: false, profile_id: None };
    for i in 0..5_200 {
        let s = session(i);
        let file = SessionFile { path: s.source_path.clone(), root: root.clone(), size: 1, mtime_ns: 1 };
        store.upsert(&Parsed { session: s, messages: vec![] }, &file, false).unwrap();
    }
    let oldest = store.find("native-00000000").unwrap().expect("oldest session is found by native id");
    assert_eq!(oldest.internal_id, "codex:00000000");
    assert!(store.find("codex:00000001").unwrap().is_some(), "and by internal id");
    assert!(store.find("does-not-exist").unwrap().is_none());
    assert_eq!(store.query(&Filter { limit: 5, ..Default::default() }).unwrap().len(), 5);
}

#[test]
fn integrity_check_runs_once_then_is_skipped_but_corruption_is_still_recovered() {
    let d = tempfile::tempdir().unwrap();
    let (idx, usr) = (d.path().join("index.db"), d.path().join("user.db"));
    drop(Store::open_at(&idx, &usr).unwrap());
    assert!(d.path().join("index.verified").exists(), "a clean check leaves a marker");
    // A garbage file is quarantined and rebuilt even though the marker is fresh.
    std::fs::write(&idx, vec![0x42u8; 8192]).unwrap();
    let s = Store::open_at(&idx, &usr).expect("damaged index is rebuilt");
    assert!(s.query(&Filter { limit: 1, ..Default::default() }).unwrap().is_empty());
    assert!(std::fs::read_dir(d.path()).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().contains("corrupt-")));
}

fn put(store: &mut Store, i: usize, texts: &[&str]) {
    use agentterm::domain::{Message, Role};
    let s = session(i);
    let root = StorageRoot { path: PathBuf::from("C:/s"), archived: false, profile_id: None };
    let file = SessionFile { path: s.source_path.clone(), root, size: 1, mtime_ns: 1 };
    let messages = texts.iter().map(|t| Message { role: Role::User, text: (*t).to_string() }).collect();
    store.upsert(&Parsed { session: s, messages }, &file, true).unwrap();
}

fn hits(store: &Store, text: &str) -> usize {
    store.query(&Filter { text: text.into(), limit: 1000, ..Default::default() }).unwrap().len()
}

#[test]
fn replacing_and_removing_sessions_only_touches_their_own_searchable_text() {
    let d = tempfile::tempdir().unwrap();
    let mut store = Store::open_at(&d.path().join("index.db"), &d.path().join("user.db")).unwrap();
    put(&mut store, 1, &["alpha one", "alpha two"]);
    put(&mut store, 2, &["beta one"]);
    put(&mut store, 3, &["gamma one", "gamma two", "gamma three"]);
    assert_eq!((hits(&store, "alpha"), hits(&store, "beta"), hits(&store, "gamma")), (1, 1, 1));
    put(&mut store, 2, &["delta only"]); // replace the middle session
    put(&mut store, 1, &["alpha again"]); // and the first one, after later rows exist
    assert_eq!((hits(&store, "beta"), hits(&store, "delta"), hits(&store, "alpha"), hits(&store, "gamma")), (0, 1, 1, 1));
    assert_eq!(store.indexed_message_count().unwrap(), 1 + 1 + 3, "no stale or duplicated rows");
    store.remove_path("C:/s/3.jsonl").unwrap();
    assert_eq!((hits(&store, "gamma"), store.indexed_message_count().unwrap()), (0, 2));
}

#[test]
fn sessions_indexed_before_ranges_existed_are_still_replaced_cleanly() {
    let d = tempfile::tempdir().unwrap();
    let (idx, usr) = (d.path().join("index.db"), d.path().join("user.db"));
    let mut store = Store::open_at(&idx, &usr).unwrap();
    put(&mut store, 1, &["legacy words"]);
    drop(store);
    // Simulate a v0.2.x index: no recorded ranges.
    rusqlite::Connection::open(&idx).unwrap().execute("DELETE FROM fts_ranges", []).unwrap();
    let mut store = Store::open_at(&idx, &usr).unwrap();
    put(&mut store, 1, &["fresh words"]);
    assert_eq!((hits(&store, "legacy"), hits(&store, "fresh"), store.indexed_message_count().unwrap()), (0, 1, 1));
}

#[test]
fn project_filter_covers_every_equivalent_path_spelling_without_duplicates() {
    let d = tempfile::tempdir().unwrap();
    let mut store = Store::open_at(&d.path().join("index.db"), &d.path().join("user.db")).unwrap();
    let root = StorageRoot { path: PathBuf::from("C:/s"), archived: false, profile_id: None };
    let dirs = [r"C:\Work\App", "c:/work/app/", r"C:\Work\App\", r"C:\Work\Other"];
    for (i, dir) in dirs.iter().enumerate() {
        let mut s = session(i);
        s.working_directory = Some(PathBuf::from(dir));
        let file = SessionFile { path: s.source_path.clone(), root: root.clone(), size: 1, mtime_ns: 1 };
        store.upsert(&Parsed { session: s, messages: vec![] }, &file, false).unwrap();
    }
    let ids = |dir: &str| {
        let mut v: Vec<String> = store
            .query(&Filter { project: Some(PathBuf::from(dir)), ..Default::default() })
            .unwrap()
            .into_iter()
            .map(|s| s.internal_id)
            .collect();
        v.sort();
        v
    };
    if cfg!(windows) {
        let all = ids(r"C:\Work\App");
        assert_eq!(all, vec!["codex:00000000", "codex:00000001", "codex:00000002"]);
        assert_eq!(ids("C:/WORK/app/"), all, "any spelling selects the same set");
        assert_eq!(ids(r"C:\Work\Other"), vec!["codex:00000003"], "unrelated directories stay separate");
    }
    assert!(ids(r"C:\Work\Missing").is_empty());
}

/// Root cause of the intermittent `tests/sync.rs` failure: two openers of a not yet initialised index both ran the
/// schema DDL, the loser got "table sessions already exists" and that was mistaken for corruption (the file was
/// renamed, or the rename failed with a sharing violation). Opening concurrently must never fail or quarantine.
#[test]
fn concurrent_first_open_of_the_index_is_race_free_and_never_quarantines() {
    use std::sync::{Arc, Barrier};
    for round in 0..25 {
        let d = tempfile::tempdir().unwrap();
        let (idx, usr) = (d.path().join("index.db"), d.path().join("user.db"));
        let n = 6;
        let gate = Arc::new(Barrier::new(n));
        let hs: Vec<_> = (0..n)
            .map(|_| {
                let (idx, usr, gate) = (idx.clone(), usr.clone(), gate.clone());
                std::thread::spawn(move || {
                    gate.wait();
                    Store::open_at(&idx, &usr).map(|_| ()).map_err(|e| e.to_string())
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap().unwrap_or_else(|e| panic!("round {round}: open failed: {e}"));
        }
        assert!(
            !std::fs::read_dir(d.path()).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().contains("corrupt-")),
            "round {round}"
        );
    }
}
