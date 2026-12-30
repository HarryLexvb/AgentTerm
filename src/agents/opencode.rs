//! OpenCode adapter (stable "V1" line, the `opencode` command).
//!
//! Verified upstream contract (anomalyco/opencode, tag v1.18.15, read from source and the docs at opencode.ai; the
//! tool is NOT installed on this machine, so nothing below was observed at runtime):
//! - Data dir `$XDG_DATA_HOME/opencode`, default `~/.local/share/opencode` (on Windows
//!   `%USERPROFILE%\.local\share\opencode`); SQLite file `opencode.db` (`OPENCODE_DB` overrides it), WAL mode with a
//!   5 s busy timeout (`packages/core/src/database/database.ts`).
//! - Tables (initial migration `20260127222353_familiar_lady_ursula.ts`): `project(id, worktree, ...)`,
//!   `session(id, project_id, parent_id, slug, directory, title, version, time_created, time_updated, time_archived,
//!   ...)`, `message(id, session_id, time_created, time_updated, data)`, `part(id, message_id, session_id,
//!   time_created, time_updated, data)`. `data` is JSON: messages carry `role`, assistant messages `providerID` and
//!   `modelID`, user messages `model: {providerID, modelID}`; text parts are `{"type":"text","text":..}`. On Windows
//!   paths are stored with forward slashes. Child (subagent) sessions have a `parent_id`.
//! - `opencode` (optionally in a project directory) starts a session; `opencode --session <id>` continues one;
//!   `opencode session delete <id>` exists upstream but is not used: deletion stays unsupported.
//!
//! The `time_*` columns are epoch milliseconds (verified at v1.18.15: `Timestamps` uses `Date.now()`).
//!
//! Not verified (so not relied on): the JSON-to-SQLite migration of old installs (only `opencode.db` is read), non-default
//! channel database names, the V2 beta line (a different storage layout may apply). The database is opened strictly
//! read-only and never migrated or copied; if the expected columns are missing the storage is treated as an
//! unsupported version and nothing is indexed.
use super::*;
use crate::config::Config;
use crate::platform::{home_dir, short_hash};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::HashMap;
use std::ffi::OsString;

/// Upper bounds for one read: sessions per discovery, messages and parts per session.
const MAX_SESSIONS: usize = 5_000;
const MAX_MESSAGES: usize = 5_000;
const MAX_PARTS: usize = 50_000;

pub struct OpenCodeAdapter {
    exe_override: Option<PathBuf>,
    enabled: std::sync::atomic::AtomicBool,
    data_dir: PathBuf,
    db: PathBuf,
}

impl OpenCodeAdapter {
    pub fn new(cfg: &Config) -> Self {
        let id = Self::id();
        let data_dir = if let Some(h) = cfg.agents.get(id).and_then(|a| a.home.clone()) {
            h
        } else if let Some(x) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            PathBuf::from(x).join("opencode")
        } else {
            home_dir().unwrap_or_default().join(".local").join("share").join("opencode")
        };
        let db = match std::env::var_os("OPENCODE_DB").filter(|v| !v.is_empty() && v.as_os_str() != ":memory:") {
            Some(p) => {
                let p = PathBuf::from(p);
                if p.is_absolute() { p } else { data_dir.join(p) }
            }
            None => data_dir.join("opencode.db"),
        };
        OpenCodeAdapter {
            exe_override: cfg.agent_executable(id),
            enabled: std::sync::atomic::AtomicBool::new(cfg.agent_enabled(id)),
            data_dir,
            db,
        }
    }

    fn id() -> AgentId {
        AgentId::new("opencode").expect("valid id")
    }

    fn root(&self) -> StorageRoot {
        StorageRoot { path: self.data_dir.clone(), archived: false, profile_id: None }
    }

    fn exe(&self) -> Result<PathBuf> {
        super::resolve_cataloged("opencode", self.exe_override.as_deref()).ok_or(Error::AgentMissing("opencode"))
    }

    /// Read-only connection; `None` when the database does not exist or cannot be opened (for example locked).
    fn open_ro(&self) -> Option<Connection> {
        if !self.db.is_file() {
            return None;
        }
        let conn = Connection::open_with_flags(&self.db, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
        conn.busy_timeout(std::time::Duration::from_secs(2)).ok()?;
        conn.execute_batch("PRAGMA query_only = ON;").ok()?;
        Some(conn)
    }

    /// Every column this adapter reads must exist; otherwise the storage version is unsupported.
    fn schema_problem(conn: &Connection) -> Option<String> {
        const NEEDED: &[(&str, &[&str])] = &[
            ("session", &["id", "project_id", "parent_id", "directory", "title", "time_created", "time_updated", "time_archived"]),
            ("message", &["id", "session_id", "time_created", "data"]),
            ("part", &["id", "message_id", "session_id", "time_created", "data"]),
        ];
        for (table, cols) in NEEDED {
            let have: Vec<String> = conn
                .prepare(&format!("PRAGMA table_info({table})"))
                .and_then(|mut st| st.query_map([], |r| r.get::<_, String>(1)).map(|rows| rows.flatten().collect()))
                .unwrap_or_default();
            if let Some(missing) = cols.iter().find(|c| !have.iter().any(|h| h == *c)) {
                return Some(format!("unsupported OpenCode database: table `{table}` has no column `{missing}`"));
            }
        }
        None
    }

    fn virtual_path(&self, id: &str) -> PathBuf {
        PathBuf::from(format!("{}#{id}", self.db.display()))
    }

    /// `<db>#<session id>` back into the session id (only for this adapter's own database).
    fn session_of(&self, path: &Path) -> Option<String> {
        let s = path.to_string_lossy();
        let (db, id) = s.rsplit_once('#')?;
        (crate::projects::path_key(Path::new(db)) == crate::projects::path_key(&self.db) && valid_native_id(id)).then(|| id.to_string())
    }
}

/// The `time_*` columns are epoch milliseconds (v1.18.15: `Timestamps` helper uses `Date.now()`, readers use
/// `DateTime.makeUnsafe`, i.e. milliseconds; `packages/core/src/database/schema.sql.ts`, `session/info.ts`).
fn to_ms(v: i64) -> i64 {
    v
}

fn native_dir(d: &str) -> PathBuf {
    if cfg!(windows) { PathBuf::from(d.replace('/', "\\")) } else { PathBuf::from(d) }
}

impl AgentAdapter for OpenCodeAdapter {
    fn capabilities(&self) -> &'static [Capability] {
        // No LiveMonitor (the database is not watched incrementally) and no DeleteSession (the only documented
        // mechanism is the CLI's own command, which AgentTerm does not run).
        &[
            Capability::DetectInstallation,
            Capability::DiscoverSessions,
            Capability::ReadHistory,
            Capability::NewSession,
            Capability::ResumeSession,
        ]
    }
    fn launch_enabled(&self) -> bool {
        self.enabled.load(std::sync::atomic::Ordering::Relaxed)
    }
    fn set_launch_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, std::sync::atomic::Ordering::Relaxed);
    }
    fn display_name(&self) -> &'static str {
        "OpenCode"
    }
    fn process_names(&self) -> &'static [&'static str] {
        &["opencode.exe", "opencode"]
    }
    fn host_runtimes(&self) -> &'static [&'static str] {
        &["node.exe", "node", "bun.exe", "bun"]
    }
    fn kind(&self) -> AgentId {
        OpenCodeAdapter::id()
    }
    fn detect_installation(&self) -> Installation {
        Installation { executable: self.exe().ok() }
    }
    fn discover_profiles(&self) -> Vec<Profile> {
        Vec::new()
    }
    fn storage_roots(&self) -> Vec<StorageRoot> {
        vec![self.root()]
    }

    /// One virtual file per top-level, non-archived session: `<db>#<id>`, with the session's own update time as its
    /// modification time, so unchanged sessions are skipped without opening them again.
    fn discover_sessions(&self) -> Vec<SessionFile> {
        let Some(conn) = self.open_ro() else { return Vec::new() };
        if Self::schema_problem(&conn).is_some() {
            return Vec::new();
        }
        let root = self.root();
        let sql = format!(
            "SELECT id, time_updated FROM session WHERE parent_id IS NULL AND time_archived IS NULL ORDER BY time_updated DESC LIMIT {MAX_SESSIONS}"
        );
        let Ok(mut st) = conn.prepare(&sql) else { return Vec::new() };
        let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))) else { return Vec::new() };
        rows.flatten()
            .filter(|(id, _)| valid_native_id(id))
            .map(|(id, updated)| SessionFile {
                path: self.virtual_path(&id),
                root: root.clone(),
                size: 1,
                mtime_ns: to_ms(updated) as i128 * 1_000_000,
            })
            .collect()
    }

    fn file_for_path(&self, _path: &Path) -> Option<SessionFile> {
        None // database changes are picked up by a full refresh, not per path
    }

    fn read_session(&self, file: &SessionFile, content: Content) -> Result<Option<Parsed>> {
        let Some(id) = self.session_of(&file.path) else { return Ok(None) };
        let Some(conn) = self.open_ro() else {
            return Err(Error::Invalid(format!("OpenCode database {} is not readable", self.db.display())));
        };
        if let Some(p) = Self::schema_problem(&conn) {
            return Err(Error::Invalid(p));
        }
        let row = conn
            .query_row(
                "SELECT directory, title, time_created, time_updated, parent_id, time_archived FROM session WHERE id = ?1",
                [&id],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<i64>>(5)?,
                    ))
                },
            )
            .map_err(Error::from)?;
        let (directory, title, created, updated, parent, archived) = row;
        if parent.is_some() || archived.is_some() {
            return Ok(None); // subagent or archived sessions are not listed
        }
        // Text parts per message (bounded), skipping synthetic and ignored parts.
        let mut parts: HashMap<String, String> = HashMap::new();
        {
            let mut st = conn.prepare(&format!(
                "SELECT message_id, data FROM part WHERE session_id = ?1 AND json_extract(data, '$.type') = 'text' ORDER BY time_created, id LIMIT {MAX_PARTS}"
            ))?;
            for r in st.query_map([&id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.flatten() {
                let Ok(v) = serde_json::from_str::<Value>(&r.1) else { continue }; // corrupt record: skip
                if v.get("synthetic").and_then(Value::as_bool) == Some(true) || v.get("ignored").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                if let Some(t) = v.get("text").and_then(Value::as_str) {
                    let e = parts.entry(r.0).or_default();
                    if !e.is_empty() {
                        e.push('\n');
                    }
                    e.push_str(t);
                }
            }
        }
        let (mut count, mut first_user, mut provider, mut model) = (0u32, None::<String>, None::<String>, None::<String>);
        let mut col = Collector::new(content);
        let mut st =
            conn.prepare(&format!("SELECT id, data FROM message WHERE session_id = ?1 ORDER BY time_created, id LIMIT {MAX_MESSAGES}"))?;
        for r in st.query_map([&id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.flatten() {
            let Ok(v) = serde_json::from_str::<Value>(&r.1) else { continue };
            let role = match v.get("role").and_then(Value::as_str) {
                Some("user") => Role::User,
                Some("assistant") => Role::Assistant,
                _ => continue,
            };
            // Provider and model exactly as recorded; the last explicit pair wins, nothing is inferred.
            let (p, m) = match role {
                Role::Assistant => (v.get("providerID"), v.get("modelID")),
                Role::User => (v.pointer("/model/providerID"), v.pointer("/model/modelID")),
            };
            if let (Some(p), Some(m)) = (p.and_then(Value::as_str), m.and_then(Value::as_str))
                && !p.is_empty()
                && !m.is_empty()
            {
                provider = Some(crate::sanitize::one_line(p, 60));
                model = Some(crate::sanitize::one_line(m, 100));
            }
            let Some(text) = parts.get(&r.0).filter(|t| !t.trim().is_empty()) else { continue };
            count += 1;
            if role == Role::User && first_user.is_none() {
                first_user = title_from(text);
            }
            col.push(role, text);
        }
        if count == 0 {
            return Ok(None);
        }
        let cwd = directory.filter(|d| !d.is_empty() && d.len() < 1024 && !d.chars().any(char::is_control)).map(|d| native_dir(&d));
        let title = title.and_then(|t| title_from(&t)).or(first_user);
        let session = Session {
            internal_id: format!("opencode:{}:{id}", short_hash(&self.db.to_string_lossy())),
            agent: OpenCodeAdapter::id(),
            native_id: id,
            profile_id: None,
            title,
            project_name: project_name(cwd.as_deref()),
            working_directory: cwd,
            source_path: file.path.clone(),
            created_at: created.map(|c| to_ms(c) / 1000),
            updated_at: to_ms(updated) / 1000,
            message_count: count,
            archived: false,
            favorite: false,
            alias: None,
            tags: Vec::new(),
            provider,
            model,
        };
        Ok(Some(Parsed { session, messages: col.finish() }))
    }

    fn read_conversation(&self, session: &Session, tail: usize) -> Result<Vec<Message>> {
        let file = SessionFile { path: session.source_path.clone(), root: self.root(), size: 1, mtime_ns: 0 };
        Ok(self.read_session(&file, Content::Tail(tail))?.map(|p| p.messages).unwrap_or_default())
    }

    fn create_resume_launch_spec(&self, req: &ResumeRequest) -> Result<LaunchSpec> {
        if !valid_native_id(&req.native_id) {
            return Err(Error::Invalid(format!("invalid session id: {:?}", req.native_id)));
        }
        if let Some(d) = &req.cwd {
            require_dir(d)?;
        }
        Ok(base_spec(self.exe()?, vec![OsString::from("--session"), OsString::from(&req.native_id)], req.cwd.clone(), "OpenCode".into()))
    }

    fn create_new_session_launch_spec(&self, dir: &Path, _profile: Option<&Profile>) -> Result<LaunchSpec> {
        require_dir(dir)?;
        Ok(base_spec(self.exe()?, Vec::new(), Some(dir.to_path_buf()), "OpenCode".into()))
    }

    fn validate_capabilities(&self) -> Vec<String> {
        let mut v = Vec::new();
        if self.exe().is_err() {
            v.push("opencode executable not found".into());
        }
        if let Some(conn) = self.open_ro()
            && let Some(p) = Self::schema_problem(&conn)
        {
            v.push(p);
        }
        v
    }

    fn resume_issue(&self, session: &Session, _profiles: &[Profile]) -> Option<ResumeIssue> {
        dir_issue(session)
    }
}
