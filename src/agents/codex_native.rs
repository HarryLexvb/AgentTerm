//! Read-only access to the metadata Codex itself keeps next to its rollout files.
//!
//! Verified locally against codex-cli 0.175.0 (read-only comparison, counts only):
//! - `session_index.jsonl`: `{"id","thread_name","updated_at"}` lines, appended on rename; the last line per id wins.
//!   Its `thread_name` equals `threads.name` in the state database, so it is the native (user-visible) title.
//! - `state_<N>.sqlite` table `threads`: `title` is identical to `first_user_message` in every row (not a native
//!   title), `archived` and `source`/`thread_source` mark archived and subagent threads, `rollout_path` points at
//!   the conversation file, which may no longer exist.
//!
//! Nothing here writes: the database is opened read-only with `query_only`, the index file is only read.
use super::{NativeAudit, NativeEntry, NativeTimes};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::HashMap;
use std::io::BufRead;
use std::path::{Path, PathBuf};

/// Upper bounds so a damaged or huge store cannot exhaust memory.
const MAX_INDEX_BYTES: u64 = 64 << 20;
const MAX_INDEX_LINE: usize = 64 << 10;
const MAX_THREADS: usize = 200_000;
const MAX_TITLE_CHARS: usize = 300;

/// Latest native thread name per native id from `session_index.jsonl` (empty when absent or unreadable).
pub fn thread_names(home: &Path) -> HashMap<String, String> {
    let path = home.join("session_index.jsonl");
    let mut out: HashMap<String, (String, String)> = HashMap::new();
    let Ok(file) = std::fs::File::open(&path) else { return HashMap::new() };
    if file.metadata().map(|m| m.len() > MAX_INDEX_BYTES).unwrap_or(true) {
        return HashMap::new();
    }
    for line in std::io::BufReader::new(file).lines().map_while(Result::ok) {
        if line.len() > MAX_INDEX_LINE {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        let (Some(id), Some(name)) = (v.get("id").and_then(Value::as_str), v.get("thread_name").and_then(Value::as_str)) else { continue };
        let name = crate::sanitize::one_line(name.trim(), MAX_TITLE_CHARS);
        if name.is_empty() {
            continue;
        }
        let at = v.get("updated_at").and_then(Value::as_str).unwrap_or_default().to_string();
        match out.get(id) {
            Some((prev, _)) if *prev > at => {}
            _ => {
                out.insert(id.to_string(), (at, name));
            }
        }
    }
    out.into_iter().map(|(id, (_, name))| (id, name)).collect()
}

/// The newest `state_<N>.sqlite` in `home`.
fn state_db(home: &Path) -> Option<PathBuf> {
    std::fs::read_dir(home)
        .ok()?
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let n: u32 = name.strip_prefix("state_")?.strip_suffix(".sqlite")?.parse().ok()?;
            Some((n, e.path()))
        })
        .max_by_key(|(n, _)| *n)
        .map(|(_, p)| p)
}

fn open_read_only(path: &Path) -> Option<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    conn.busy_timeout(std::time::Duration::from_secs(2)).ok()?;
    conn.execute_batch("PRAGMA query_only = ON;").ok()?;
    Some(conn)
}

/// The recorded rollout path, or its zstd-compressed sibling (`<path>.zst`: Codex 0.175 compresses older rollouts but
/// keeps recording the `.jsonl` name).
fn rollout_exists(recorded: &str) -> bool {
    let p = Path::new(recorded.strip_prefix(r"\\?\").unwrap_or(recorded));
    p.is_file() || std::fs::metadata(format!("{}.zst", p.display())).is_ok_and(|m| m.is_file())
}

/// Compares the native thread list with what exists on disk. `None` when the state database is missing or its
/// `threads` table lacks the columns this reads (unsupported version: reported, never guessed).
/// Logical conversation times from `state_<N>.sqlite` (`threads.created_at` / `threads.updated_at`, Unix seconds).
/// Verified against Codex 0.175.0: its `resume --all` picker sorts by `updated_at` (178 of 178 rows matched in
/// the UAT; `recency_at` matched 15) and shows Created by `created_at`. One read-only, bounded query per call.
pub fn thread_times(home: &Path) -> HashMap<String, NativeTimes> {
    let mut out = HashMap::new();
    let Some(conn) = state_db(home).and_then(|db| open_read_only(&db)) else { return out };
    let Ok(mut st) = conn.prepare(&format!("SELECT id, created_at, updated_at FROM threads LIMIT {MAX_THREADS}")) else { return out };
    let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<i64>>(2)?))) else {
        return out;
    };
    for (id, created, updated) in rows.flatten() {
        // Both must be plausible epochs (seconds); anything else keeps the file-derived time.
        if let (Some(created), Some(updated)) = (created, updated)
            && created > 0
            && updated > 0
            && updated < 1 << 36
        {
            out.insert(id, NativeTimes { created, updated });
        }
    }
    out
}

pub fn audit(home: &Path) -> Option<NativeAudit> {
    let db = state_db(home)?;
    let conn = open_read_only(&db)?;
    let cols: Vec<String> =
        conn.prepare("PRAGMA table_info(threads)").ok()?.query_map([], |r| r.get::<_, String>(1)).ok()?.flatten().collect();
    let has = |c: &str| cols.iter().any(|x| x == c);
    if !(has("id") && has("rollout_path")) {
        return None;
    }
    let sel = |c: &str, fallback: &str| if has(c) { c.to_string() } else { fallback.to_string() };
    let sql = format!(
        "SELECT id, rollout_path, {}, {}, {}, {} FROM threads LIMIT {MAX_THREADS}",
        sel("archived", "0"),
        sel("source", "''"),
        sel("thread_source", "''"),
        sel("first_user_message", "'x'")
    );
    let mut st = conn.prepare(&sql).ok()?;
    let rows = st
        .query_map([], |r| {
            let source: String = r.get::<_, Option<String>>(3)?.unwrap_or_default();
            let thread_source: String = r.get::<_, Option<String>>(4)?.unwrap_or_default();
            let rollout: String = r.get(1)?;
            Ok(NativeEntry {
                id: r.get(0)?,
                archived: r.get::<_, i64>(2).unwrap_or(0) != 0,
                subagent: thread_source == "subagent" || source.contains("\"subagent\""),
                file_exists: !rollout.is_empty() && rollout_exists(&rollout),
                no_prompt: r.get::<_, Option<String>>(5)?.unwrap_or_default().trim().is_empty(),
            })
        })
        .ok()?;
    let entries: Vec<NativeEntry> = rows.flatten().collect();
    Some(NativeAudit { source: db.file_name()?.to_string_lossy().into_owned(), entries })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_thread_name_wins_and_garbage_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("session_index.jsonl"),
            concat!(
                "{\"id\":\"a\",\"thread_name\":\"old\",\"updated_at\":\"2026-01-01T00:00:00Z\"}\n",
                "not json\n",
                "{\"id\":\"a\",\"thread_name\":\"new\",\"updated_at\":\"2026-02-01T00:00:00Z\"}\n",
                "{\"id\":\"b\",\"thread_name\":\"  \",\"updated_at\":\"2026-02-01T00:00:00Z\"}\n",
                "{\"id\":\"a\",\"thread_name\":\"stale\",\"updated_at\":\"2025-01-01T00:00:00Z\"}\n",
            ),
        )
        .unwrap();
        let names = thread_names(dir.path());
        assert_eq!(names.get("a").map(String::as_str), Some("new"));
        assert!(!names.contains_key("b"));
    }

    #[test]
    fn missing_files_are_not_errors() {
        let dir = tempfile::tempdir().unwrap();
        assert!(thread_names(dir.path()).is_empty());
        assert!(audit(dir.path()).is_none());
    }

    #[test]
    fn audit_classifies_threads_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let present = dir.path().join("rollout.jsonl");
        std::fs::write(&present, "{}").unwrap();
        let db = dir.path().join("state_9.sqlite");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch("CREATE TABLE threads(id TEXT, rollout_path TEXT, archived INTEGER, source TEXT, thread_source TEXT);").unwrap();
        let mut ins = conn.prepare("INSERT INTO threads VALUES(?1,?2,?3,?4,?5)").unwrap();
        ins.execute(rusqlite::params!["t1", present.to_string_lossy(), 0, "cli", "user"]).unwrap();
        ins.execute(rusqlite::params!["t2", "Z:/gone.jsonl", 1, "cli", "user"]).unwrap();
        ins.execute(rusqlite::params!["t3", "Z:/gone2.jsonl", 0, "{\"subagent\":{}}", "subagent"]).unwrap();
        drop(ins);
        drop(conn);
        let before = std::fs::read(&db).unwrap();
        let a = audit(dir.path()).unwrap();
        assert_eq!(a.entries.len(), 3);
        assert_eq!(a.entries.iter().filter(|e| e.file_exists).count(), 1);
        assert_eq!(a.entries.iter().filter(|e| e.archived).count(), 1);
        assert_eq!(a.entries.iter().filter(|e| e.subagent).count(), 1);
        assert_eq!(std::fs::read(&db).unwrap(), before, "the native database must not change");
    }
}
