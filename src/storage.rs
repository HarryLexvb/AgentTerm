//! SQLite index (rebuildable) plus a separate user-metadata database.
use crate::agents::{Parsed, SessionFile};
use crate::domain::{AgentId, Session};
use crate::error::{Error, Result, io_err};
use crate::platform::AppPaths;
use crate::search;
use rusqlite::types::Value as Sql;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub struct Store {
    conn: Connection,
}

/// Which conversations a history query shows, by archive state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ArchiveScope {
    /// Every conversation, archived or not (the default: global history).
    #[default]
    All,
    /// Conversations that are not archived.
    Live,
    Archived,
}

impl ArchiveScope {
    pub fn next(self) -> Self {
        match self {
            ArchiveScope::All => ArchiveScope::Live,
            ArchiveScope::Live => ArchiveScope::Archived,
            ArchiveScope::Archived => ArchiveScope::All,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            ArchiveScope::All => "All statuses",
            ArchiveScope::Live => "Non-archived",
            ArchiveScope::Archived => "Archived",
        }
    }
}

/// Ordering of history queries (newest first).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortKey {
    #[default]
    Updated,
    Created,
}

impl SortKey {
    pub fn next(self) -> Self {
        match self {
            SortKey::Updated => SortKey::Created,
            SortKey::Created => SortKey::Updated,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            SortKey::Updated => "Sort: updated",
            SortKey::Created => "Sort: created",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub archive: ArchiveScope,
    pub sort: SortKey,
    pub agent: Option<AgentId>,
    pub favorites_only: bool,
    pub project: Option<PathBuf>,
    /// Exact internal or native id.
    pub id: Option<String>,
    pub text: String,
    pub limit: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectRow {
    pub directory: PathBuf,
    pub name: String,
    pub sessions: usize,
    pub latest: i64,
}

#[derive(Clone, Debug)]
pub struct KnownFile {
    pub size: u64,
    pub mtime_ns: String,
    pub internal_id: String,
    pub content_indexed: bool,
}

const INDEX_SCHEMA_V1: &str = "
CREATE TABLE sessions(
  internal_id TEXT PRIMARY KEY, agent TEXT NOT NULL, native_id TEXT NOT NULL, profile_id TEXT,
  title TEXT, project_name TEXT, working_directory TEXT, source_path TEXT NOT NULL UNIQUE,
  created_at INTEGER, updated_at INTEGER NOT NULL, message_count INTEGER NOT NULL DEFAULT 0,
  archived INTEGER NOT NULL DEFAULT 0, file_size INTEGER NOT NULL, file_mtime_ns TEXT NOT NULL,
  content_indexed INTEGER NOT NULL DEFAULT 0);
CREATE INDEX idx_sessions_updated ON sessions(updated_at DESC);
CREATE INDEX idx_sessions_agent ON sessions(agent, updated_at DESC);
CREATE INDEX idx_sessions_dir ON sessions(working_directory);
CREATE VIRTUAL TABLE messages_fts USING fts5(session_id UNINDEXED, role UNINDEXED, text, tokenize='unicode61 remove_diacritics 2');
";

const USER_SCHEMA_V1: &str = "
CREATE TABLE IF NOT EXISTS u.user_meta(internal_id TEXT PRIMARY KEY, alias TEXT, favorite INTEGER NOT NULL DEFAULT 0, tags TEXT NOT NULL DEFAULT '');
";

/// Removes one session's searchable text: by recorded rowid range when known, else by a one-off table scan.
fn fts_delete(tx: &Connection, session_id: &str) -> Result<()> {
    let range: Option<(i64, i64)> =
        tx.query_row("SELECT lo, hi FROM fts_ranges WHERE session_id = ?1", [session_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    match range {
        Some((lo, hi)) => {
            tx.execute("DELETE FROM messages_fts WHERE rowid BETWEEN ?1 AND ?2", [lo, hi])?;
            tx.execute("DELETE FROM fts_ranges WHERE session_id = ?1", [session_id])?;
        }
        None => {
            tx.execute("DELETE FROM messages_fts WHERE session_id = ?1", [session_id])?;
        }
    }
    Ok(())
}

const INTEGRITY_TTL: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

fn marker_is_fresh(marker: &Path) -> bool {
    std::fs::metadata(marker).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age < INTEGRITY_TTL)
}

/// Brings a schema to its latest version. `upgrades[i]` moves version `i + 1` to `i + 2`; each step runs in one
/// transaction together with its version bump, so a failure leaves the previous version intact and nothing is dropped.
fn migrate(conn: &Connection, schema: &str, ddl_v1: &str, upgrades: &[&str]) -> Result<()> {
    let latest = 1 + upgrades.len() as i64;
    let version = |conn: &Connection| -> Result<i64> { Ok(conn.query_row(&format!("PRAGMA {schema}user_version"), [], |r| r.get(0))?) };
    let v = version(conn)?;
    if v > latest {
        return Err(Error::Invalid(format!("database schema version {v} is newer than this AgentTerm supports")));
    }
    if v == latest {
        return Ok(());
    }
    // Take the write lock first and read the version again under it: two processes opening a fresh or old index at
    // the same time serialize here (the second waits, then finds the work done) instead of both running the DDL and
    // one failing with "table already exists", which must never look like a damaged index.
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let run = || -> Result<()> {
        let mut v = version(conn)?;
        if v < 1 {
            conn.execute_batch(&format!("{ddl_v1} PRAGMA {schema}user_version = 1;"))?;
            v = 1;
        }
        for (i, step) in upgrades.iter().enumerate() {
            let to = i as i64 + 2;
            if v < to {
                conn.execute_batch(&format!("{step} PRAGMA {schema}user_version = {to};"))?;
                v = to;
            }
        }
        Ok(())
    };
    match run() {
        Ok(()) => Ok(conn.execute_batch("COMMIT")?),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

fn is_busy(e: &Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
    matches!(e, Error::Db(rusqlite::Error::SqliteFailure(f, _)) if matches!(f.code, DatabaseBusy | DatabaseLocked))
}

/// Errors that say nothing about the file's content (another process holds it, the disk or permissions refuse, the
/// handle cannot be opened). They must never lead to renaming an index another process may be using. Everything else
/// (corruption, a schema that cannot be upgraded) means the rebuildable index is set aside and rebuilt.
fn is_transient(e: &Error) -> bool {
    use rusqlite::ErrorCode::{CannotOpen, DatabaseBusy, DatabaseLocked, DiskFull, PermissionDenied, ReadOnly, SystemIoFailure};
    matches!(e, Error::Db(rusqlite::Error::SqliteFailure(f, _))
        if matches!(f.code, DatabaseBusy | DatabaseLocked | ReadOnly | SystemIoFailure | CannotOpen | DiskFull | PermissionDenied))
}

/// v2: optional provider and model as recorded by the agent (NULL = unknown, also for every row indexed before v2).
const INDEX_UPGRADES: &[&str] = &["ALTER TABLE sessions ADD COLUMN provider TEXT; ALTER TABLE sessions ADD COLUMN model TEXT;"];

impl Store {
    pub fn open(paths: &AppPaths) -> Result<Store> {
        Store::open_at(&paths.index_db(), &paths.user_db())
    }

    pub fn open_at(index: &Path, user: &Path) -> Result<Store> {
        if let Some(dir) = index.parent() {
            std::fs::create_dir_all(dir).map_err(io_err(format!("creating {}", dir.display())))?;
        }
        // Another AgentTerm process may be initialising or switching the same index to WAL right now; SQLite reports
        // that as busy/locked without waiting. Retry briefly (bounded) instead of failing or treating it as damage.
        let mut attempt = Store::try_open(index, user);
        for _ in 0..100 {
            if !matches!(&attempt, Err(e) if is_busy(e)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
            attempt = Store::try_open(index, user);
        }
        match attempt {
            Ok(s) => Ok(s),
            Err(e) if index.exists() && !is_transient(&e) && !matches!(e, Error::Invalid(_)) => {
                // The index is rebuildable: quarantine a damaged file and start fresh.
                let _ = std::fs::remove_file(index.with_extension("verified"));
                let quarantine = index.with_extension(format!("corrupt-{}", std::process::id()));
                std::fs::rename(index, &quarantine).map_err(io_err("quarantining damaged index"))?;
                for ext in ["db-wal", "db-shm"] {
                    let _ = std::fs::remove_file(index.with_extension(ext));
                }
                Store::try_open(index, user)
            }
            Err(e) => Err(e),
        }
    }

    fn try_open(index: &Path, user: &Path) -> Result<Store> {
        let conn = Connection::open(index)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        // The full-file scan costs ~150 ms on a large index, so it runs at most once per INTEGRITY_TTL (tracked by a
        // marker file next to the index). Corruption that appears in between still surfaces as a SQLite error on the
        // first real query and takes the same quarantine-and-rebuild path.
        let marker = index.with_extension("verified");
        if !marker_is_fresh(&marker) {
            let check: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
            if check != "ok" {
                let _ = std::fs::remove_file(&marker);
                return Err(Error::Db(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
                    Some(format!("index integrity check failed: {check}")),
                )));
            }
            let _ = std::fs::write(&marker, b"ok");
        }
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
        conn.execute("ATTACH DATABASE ?1 AS u", [user.to_string_lossy().as_ref()])?;
        migrate(&conn, "", INDEX_SCHEMA_V1, INDEX_UPGRADES)?;
        migrate(&conn, "u.", USER_SCHEMA_V1, &[])?;
        // Row ranges of each session's FTS rows, so replacing or removing a session never scans the whole FTS table.
        // Sessions indexed before this table existed have no range and fall back to the scanning delete once.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS fts_ranges(session_id TEXT PRIMARY KEY, lo INTEGER NOT NULL, hi INTEGER NOT NULL) WITHOUT ROWID;",
        )?;
        Ok(Store { conn })
    }

    pub fn known_files(&self) -> Result<HashMap<String, KnownFile>> {
        let mut st = self.conn.prepare("SELECT source_path, file_size, file_mtime_ns, internal_id, content_indexed FROM sessions")?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                KnownFile {
                    size: r.get::<_, i64>(1)? as u64,
                    mtime_ns: r.get(2)?,
                    internal_id: r.get(3)?,
                    content_indexed: r.get::<_, i64>(4)? != 0,
                },
            ))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn upsert(&mut self, parsed: &Parsed, file: &SessionFile, content_indexed: bool) -> Result<()> {
        let s = &parsed.session;
        // A savepoint behaves like a transaction on its own and nests inside a bulk transaction (`bulk_begin`).
        let tx = self.conn.savepoint()?;
        // Deleting from the FTS table by session id scans it; skip that for sessions the index has never seen
        // (a cold index would otherwise be quadratic).
        let existing: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE internal_id = ?1 OR source_path = ?2)",
            params![s.internal_id, s.source_path.to_string_lossy().as_ref()],
            |r| r.get(0),
        )?;
        if existing {
            fts_delete(&tx, &s.internal_id)?;
            tx.execute("DELETE FROM sessions WHERE source_path = ?1", [s.source_path.to_string_lossy().as_ref()])?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO sessions(internal_id, agent, native_id, profile_id, title, project_name, working_directory,
               source_path, created_at, updated_at, message_count, archived, file_size, file_mtime_ns, content_indexed, provider, model)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
            params![
                s.internal_id,
                s.agent.as_str(),
                s.native_id,
                s.profile_id,
                s.title,
                s.project_name,
                s.working_directory.as_ref().map(|p| p.to_string_lossy().into_owned()),
                s.source_path.to_string_lossy().as_ref(),
                s.created_at,
                s.updated_at,
                s.message_count,
                s.archived,
                file.size as i64,
                file.mtime_ns.to_string(),
                content_indexed,
                s.provider,
                s.model
            ],
        )?;
        if content_indexed && !parsed.messages.is_empty() {
            let before: i64 = tx.query_row("SELECT COALESCE(MAX(rowid), 0) FROM messages_fts", [], |r| r.get(0))?;
            {
                let mut ins = tx.prepare("INSERT INTO messages_fts(session_id, role, text) VALUES (?1,?2,?3)")?;
                for m in &parsed.messages {
                    ins.execute(params![s.internal_id, m.role.as_str(), m.text])?;
                }
            }
            // New rows get consecutive rowids above the previous maximum.
            let hi: i64 = tx.query_row("SELECT MAX(rowid) FROM messages_fts", [], |r| r.get(0))?;
            tx.execute("INSERT OR REPLACE INTO fts_ranges(session_id, lo, hi) VALUES (?1,?2,?3)", params![s.internal_id, before + 1, hi])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Opens one outer transaction so many `upsert`s share a commit. Every commit of an FTS5 table writes (and
    /// periodically merges) a segment, so committing per session made a cold index of large histories ~10x slower.
    /// Readers on other connections see the batch only after `bulk_end`.
    pub fn bulk_begin(&mut self) -> Result<()> {
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        Ok(())
    }

    pub fn bulk_end(&mut self) -> Result<()> {
        if !self.conn.is_autocommit() {
            self.conn.execute_batch("COMMIT")?;
        }
        Ok(())
    }

    pub fn known_file(&self, path: &str) -> Result<Option<KnownFile>> {
        Ok(self
            .conn
            .query_row("SELECT file_size, file_mtime_ns, internal_id, content_indexed FROM sessions WHERE source_path = ?1", [path], |r| {
                Ok(KnownFile { size: r.get::<_, i64>(0)? as u64, mtime_ns: r.get(1)?, internal_id: r.get(2)?, content_indexed: r.get(3)? })
            })
            .optional()?)
    }

    /// Removes the index entry (and its searchable text) for one source file. Returns the number removed.
    pub fn remove_path(&mut self, path: &str) -> Result<usize> {
        self.remove_where("source_path = ?1", path.to_string())
    }

    /// Removes every entry below a directory (used when a project directory disappears).
    pub fn remove_under(&mut self, dir: &str) -> Result<usize> {
        let mut prefix = dir.trim_end_matches(['\\', '/']).to_string();
        let sep = if prefix.contains('\\') { '\\' } else { '/' };
        prefix.push(sep);
        let esc = prefix.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
        self.remove_where("source_path LIKE ?1 || '%' ESCAPE '\\'", esc)
    }

    fn remove_where(&mut self, cond: &str, arg: String) -> Result<usize> {
        let ids: Vec<String> = {
            let mut st = self.conn.prepare(&format!("SELECT internal_id FROM sessions WHERE {cond}"))?;
            let rows = st.query_map([&arg], |r| r.get(0))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        if ids.is_empty() {
            return Ok(0);
        }
        let tx = self.conn.transaction()?;
        for id in &ids {
            fts_delete(&tx, id)?;
        }
        tx.execute(&format!("DELETE FROM sessions WHERE {cond}"), [&arg])?;
        tx.commit()?;
        Ok(ids.len())
    }

    /// Applies agent-recorded names to indexed sessions (rows whose title already matches are untouched).
    /// Returns the number of titles changed.
    pub fn apply_native_titles(&mut self, agent: AgentId, names: &std::collections::HashMap<String, String>) -> Result<usize> {
        if names.is_empty() {
            return Ok(0);
        }
        let tx = self.conn.transaction()?;
        let mut changed = 0;
        {
            let mut st =
                tx.prepare_cached("UPDATE sessions SET title = ?1 WHERE agent = ?2 AND native_id = ?3 AND COALESCE(title, '') <> ?1")?;
            for (id, name) in names {
                changed += st.execute(rusqlite::params![name, agent.as_str(), id])?;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Replaces file-derived times with the agent's own conversation times. Index-only: the file modification time
    /// columns that drive incremental indexing are untouched.
    pub fn apply_native_times(
        &mut self,
        agent: AgentId,
        times: &std::collections::HashMap<String, crate::agents::NativeTimes>,
    ) -> Result<usize> {
        if times.is_empty() {
            return Ok(0);
        }
        let tx = self.conn.transaction()?;
        let mut changed = 0;
        {
            let mut st = tx.prepare_cached(
                "UPDATE sessions SET created_at = ?1, updated_at = ?2 WHERE agent = ?3 AND native_id = ?4 AND (updated_at <> ?2 OR COALESCE(created_at, -1) <> ?1)",
            )?;
            for (id, t) in times {
                changed += st.execute(rusqlite::params![t.created, t.updated, agent.as_str(), id])?;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Native ids of every indexed session of `agent` (for comparison with the agent's own metadata).
    pub fn native_ids(&self, agent: AgentId) -> Result<std::collections::HashSet<String>> {
        let mut st = self.conn.prepare("SELECT native_id FROM sessions WHERE agent = ?1")?;
        let rows = st.query_map([agent.as_str()], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Removes sessions of `agent` whose source files were not seen in the latest scan.
    pub fn purge_unseen(&mut self, agent: AgentId, seen: &std::collections::HashSet<String>) -> Result<usize> {
        let stale: Vec<(String, String)> = {
            let mut st = self.conn.prepare("SELECT source_path, internal_id FROM sessions WHERE agent = ?1")?;
            let rows = st.query_map([agent.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<std::result::Result<Vec<(String, String)>, _>>()?.into_iter().filter(|(p, _)| !seen.contains(p)).collect()
        };
        let tx = self.conn.transaction()?;
        for (path, id) in &stale {
            tx.execute("DELETE FROM sessions WHERE source_path = ?1", [path])?;
            fts_delete(&tx, id)?;
        }
        tx.commit()?;
        Ok(stale.len())
    }

    /// Distinct indexed working-directory strings with the same identity as `dir`.
    fn directory_spellings(&self, dir: &Path) -> Result<Vec<String>> {
        let key = crate::projects::path_key(dir);
        let mut st = self.conn.prepare("SELECT DISTINCT working_directory FROM sessions WHERE working_directory IS NOT NULL")?;
        let all = st.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for d in all {
            let d = d?;
            if crate::projects::path_key(Path::new(&d)) == key {
                out.push(d);
            }
        }
        Ok(out)
    }

    pub fn query(&self, f: &Filter) -> Result<Vec<Session>> {
        let mut sql = String::from(
            "SELECT s.internal_id, s.agent, s.native_id, s.profile_id, s.title, s.project_name, s.working_directory, s.source_path,
                    s.created_at, s.updated_at, s.message_count, s.archived, u.alias, COALESCE(u.favorite,0), COALESCE(u.tags,''), s.provider, s.model
             FROM sessions s LEFT JOIN u.user_meta u ON u.internal_id = s.internal_id WHERE 1=1",
        );
        let mut args: Vec<Sql> = Vec::new();
        if let Some(a) = f.agent {
            sql.push_str(" AND s.agent = ?");
            args.push(a.as_str().to_string().into());
        }
        if f.favorites_only {
            sql.push_str(" AND u.favorite = 1");
        }
        match f.archive {
            ArchiveScope::All => {}
            ArchiveScope::Live => sql.push_str(" AND s.archived = 0"),
            ArchiveScope::Archived => sql.push_str(" AND s.archived = 1"),
        }
        if let Some(id) = &f.id {
            sql.push_str(" AND (s.internal_id = ? OR s.native_id = ?)");
            args.push(id.clone().into());
            args.push(id.clone().into());
        }
        if let Some(p) = &f.project {
            // Every indexed spelling that names the same directory (`path_key` identity), never just the first one.
            let spellings = self.directory_spellings(p)?;
            sql.push_str(" AND s.working_directory IN (");
            sql.push_str(&vec!["?"; spellings.len().max(1)].join(","));
            sql.push(')');
            if spellings.is_empty() {
                args.push(p.to_string_lossy().into_owned().into());
            }
            args.extend(spellings.into_iter().map(Sql::from));
        }
        for tok in search::tokens(&f.text) {
            sql.push_str(
                " AND (s.title LIKE ? ESCAPE '\\' OR s.project_name LIKE ? ESCAPE '\\' OR s.native_id LIKE ? ESCAPE '\\'
                   OR s.working_directory LIKE ? ESCAPE '\\' OR u.alias LIKE ? ESCAPE '\\'
                   OR strftime('%Y-%m-%d %H:%M', s.updated_at, 'unixepoch') LIKE ? ESCAPE '\\'",
            );
            let like = search::like_pattern(&tok);
            for _ in 0..6 {
                args.push(like.clone().into());
            }
            if let Some(ph) = search::fts_phrase(&tok) {
                sql.push_str(" OR s.internal_id IN (SELECT session_id FROM messages_fts WHERE messages_fts MATCH ?)");
                args.push(ph.into());
            }
            sql.push(')');
        }
        sql.push_str(match f.sort {
            SortKey::Updated => " ORDER BY s.updated_at DESC, s.internal_id LIMIT ?",
            SortKey::Created => " ORDER BY COALESCE(s.created_at, s.updated_at) DESC, s.internal_id LIMIT ?",
        });
        args.push((if f.limit == 0 { 1000 } else { f.limit } as i64).into());
        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map(params_from_iter(args), |r| {
            let agent: String = r.get(1)?;
            let dir: Option<String> = r.get(6)?;
            let tags: String = r.get(14)?;
            Ok(Session {
                internal_id: r.get(0)?,
                agent: AgentId::parse(&agent).unwrap_or_else(AgentId::unknown),
                native_id: r.get(2)?,
                profile_id: r.get(3)?,
                title: r.get(4)?,
                project_name: r.get(5)?,
                working_directory: dir.map(PathBuf::from),
                source_path: PathBuf::from(r.get::<_, String>(7)?),
                created_at: r.get(8)?,
                updated_at: r.get(9)?,
                message_count: r.get::<_, i64>(10)? as u32,
                archived: r.get::<_, i64>(11)? != 0,
                alias: r.get(12)?,
                favorite: r.get::<_, i64>(13)? != 0,
                tags: tags.split(',').filter(|t| !t.is_empty()).map(str::to_string).collect(),
                provider: r.get(15)?,
                model: r.get(16)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn find(&self, id_or_native: &str) -> Result<Option<Session>> {
        // Exact lookup: the id may belong to a session older than any recency-limited list.
        Ok(self.query(&Filter { id: Some(id_or_native.to_string()), limit: 1, ..Default::default() })?.into_iter().next())
    }

    /// The session of `agent` with this native id. Native ids are only unique per project for some agents, so a
    /// match in `dir` wins when several exist.
    pub fn find_native(&self, agent: AgentId, native: &str, dir: Option<&Path>) -> Result<Option<Session>> {
        let rows = self.query(&Filter { agent: Some(agent), id: Some(native.to_string()), limit: 20, ..Default::default() })?;
        let rows: Vec<Session> = rows.into_iter().filter(|s| s.native_id == native).collect();
        let key = dir.map(crate::projects::path_key);
        let pick = rows.iter().position(|s| key.is_some() && s.working_directory.as_deref().map(crate::projects::path_key) == key);
        Ok(match pick {
            Some(i) => rows.into_iter().nth(i),
            None => rows.into_iter().next(),
        })
    }

    pub fn projects(&self) -> Result<Vec<ProjectRow>> {
        let mut st = self.conn.prepare(
            "SELECT working_directory, COUNT(*), MAX(updated_at) FROM sessions
             WHERE working_directory IS NOT NULL GROUP BY working_directory ORDER BY MAX(updated_at) DESC LIMIT 1000",
        )?;
        let rows = st.query_map([], |r| {
            let d: String = r.get(0)?;
            let dir = PathBuf::from(&d);
            let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| d.clone());
            Ok(ProjectRow { directory: dir, name, sessions: r.get::<_, i64>(1)? as usize, latest: r.get(2)? })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Drops favorites, aliases and tags of a conversation whose original record was deleted.
    pub fn forget_metadata(&self, internal_id: &str) -> Result<()> {
        self.conn.execute("DELETE FROM u.user_meta WHERE internal_id = ?1", [internal_id])?;
        Ok(())
    }

    pub fn set_favorite(&self, id: &str, fav: bool) -> Result<()> {
        self.conn.execute(
            "INSERT INTO u.user_meta(internal_id, favorite) VALUES (?1, ?2)
             ON CONFLICT(internal_id) DO UPDATE SET favorite = excluded.favorite",
            params![id, fav],
        )?;
        Ok(())
    }

    /// Empty alias clears it.
    pub fn set_alias(&self, id: &str, alias: &str) -> Result<()> {
        let alias = crate::sanitize::one_line(alias, 80);
        let alias = (!alias.is_empty()).then_some(alias);
        self.conn.execute(
            "INSERT INTO u.user_meta(internal_id, alias) VALUES (?1, ?2)
             ON CONFLICT(internal_id) DO UPDATE SET alias = excluded.alias",
            params![id, alias],
        )?;
        Ok(())
    }

    /// Indexed sessions of one agent (any id, including agents without an adapter).
    pub fn count_for(&self, agent: AgentId) -> usize {
        self.conn.query_row("SELECT COUNT(*) FROM sessions WHERE agent = ?1", [agent.as_str()], |r| r.get::<_, i64>(0)).unwrap_or(0)
            as usize
    }

    pub fn counts(&self) -> Result<(usize, usize)> {
        let c =
            |a: &str| -> rusqlite::Result<i64> { self.conn.query_row("SELECT COUNT(*) FROM sessions WHERE agent = ?1", [a], |r| r.get(0)) };
        Ok((c("codex")? as usize, c("claude")? as usize))
    }

    /// Deletes all indexed message text; sessions are re-parsed on the next refresh if content is wanted.
    pub fn clear_content(&mut self) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM messages_fts", [])?;
        tx.execute("DELETE FROM fts_ranges", [])?;
        tx.execute("UPDATE sessions SET content_indexed = 0", [])?;
        tx.commit()?;
        Ok(())
    }

    pub fn indexed_message_count(&self) -> Result<usize> {
        Ok(self.conn.query_row("SELECT COUNT(*) FROM messages_fts", [], |r| r.get::<_, i64>(0))? as usize)
    }

    pub fn health(&self) -> Result<String> {
        Ok(self.conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?)
    }

    pub fn has_session(&self, id: &str) -> Result<bool> {
        Ok(self.conn.query_row("SELECT 1 FROM sessions WHERE internal_id = ?1", [id], |r| r.get::<_, i64>(0)).optional()?.is_some())
    }
}
