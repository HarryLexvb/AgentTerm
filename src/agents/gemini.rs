//! Gemini CLI adapter.
//!
//! Verified upstream contract (google-gemini/gemini-cli, stable tag v0.73.0 and `main`, read from source; the tool is
//! NOT installed on this machine, so nothing below was observed at runtime):
//! - Runtime dir `<GEMINI_CLI_HOME or user home>/.gemini`; sessions live in `tmp/<project slug>/chats/`
//!   (`packages/core/src/config/storage.ts`). The slug is the slugified basename of the project root with a numeric
//!   suffix on collision, recorded in `projects.json`; `tmp/<slug>/.project_root` holds the project path.
//! - Session files `session-<UTC minute>-<first 8 chars of the id>.jsonl` (legacy single-document `.json` is still
//!   read upstream). JSONL: first line metadata (`sessionId`, `projectHash`, `startTime`, `lastUpdated`, `summary`,
//!   `kind`), then one message per line (`type` user | gemini | info | error | warning, `content` string or parts,
//!   `model` on gemini messages), plus `{"$set":..}`, `{"$patch":..}` and `{"$rewindTo":..}` update lines
//!   (`packages/core/src/services/chatRecordingTypes.ts`, `chatRecordingService.ts`). There is no version field.
//! - `gemini` starts a new interactive session; `gemini --resume <full session id>` resumes it, looked up in the
//!   project of the current directory (`packages/cli/src/utils/sessionUtils.ts`), so resume must run in the project
//!   directory. `--delete-session` exists upstream but is not used: deletion stays unsupported.
//!
//! Update lines are applied exactly as upstream's `createJsonlRecordAccumulator` does at v0.73.0: `$set` merges
//! metadata (and `$set.messages` replaces all messages), `$patch` replaces a message's `content` by id (also via
//! `updates[]`), `removeIds` deletes and `orderIds` moves the named messages to the end in the given order, `$rewindTo` drops the named message and every
//! later one (an unknown id clears all messages). A record whose update kind is not one of these makes the preview
//! unreliable: the session is then listed as "(incomplete)" with no searchable text.
//! Not verified (so not relied on): the session id format and the first stable release that wrote JSONL.
use super::*;
use crate::config::Config;
use crate::platform::{home_dir, short_hash};
use serde_json::Value;
use std::ffi::OsString;

const MAX_LEGACY_BYTES: u64 = 32 * 1024 * 1024;

pub struct GeminiAdapter {
    exe_override: Option<PathBuf>,
    enabled: std::sync::atomic::AtomicBool,
    /// The `.gemini` runtime directory.
    home: PathBuf,
}

impl GeminiAdapter {
    pub fn new(cfg: &Config) -> Self {
        let id = AgentId::new("gemini").expect("valid id");
        let home = if let Some(h) = cfg.agents.get(id).and_then(|a| a.home.clone()) {
            h
        } else if let Some(h) = std::env::var_os("GEMINI_CLI_HOME").filter(|v| !v.is_empty()) {
            PathBuf::from(h).join(".gemini")
        } else {
            home_dir().unwrap_or_default().join(".gemini")
        };
        GeminiAdapter { exe_override: cfg.agent_executable(id), enabled: std::sync::atomic::AtomicBool::new(cfg.agent_enabled(id)), home }
    }

    fn id() -> AgentId {
        AgentId::new("gemini").expect("valid id")
    }

    fn root(&self) -> StorageRoot {
        StorageRoot { path: self.home.join("tmp"), archived: false, profile_id: None }
    }

    fn exe(&self) -> Result<PathBuf> {
        super::resolve_cataloged("gemini", self.exe_override.as_deref()).ok_or(Error::AgentMissing("gemini"))
    }

    /// Project directory recorded by Gemini CLI next to the chats of `<slug>`.
    fn project_root(&self, slug_dir: &Path) -> Option<PathBuf> {
        let text = std::fs::read_to_string(slug_dir.join(".project_root")).ok()?;
        let line = text.lines().next()?.trim();
        (!line.is_empty() && line.len() < 1024 && !line.chars().any(char::is_control)).then(|| PathBuf::from(line))
    }
}

fn is_session_file(p: &Path) -> bool {
    p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("session-") && (n.ends_with(".jsonl") || n.ends_with(".json")))
}

/// Text of a message `content` (a string or an array of parts with `text`).
fn content_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            parts.iter().filter_map(|p| p.as_str().or_else(|| p.get("text").and_then(Value::as_str))).collect::<Vec<_>>().join("\n")
        }
        _ => String::new(),
    }
}

/// One conversation message while update lines are being applied.
struct Msg {
    id: String,
    /// `None` for info, error and warning records: they take part in ordering and rewinds but are not conversation.
    role: Option<Role>,
    text: String,
    model: Option<String>,
}

#[derive(Default)]
struct Acc {
    session_id: Option<String>,
    start: Option<i64>,
    summary: Option<String>,
    subagent: bool,
    /// An update kind this adapter cannot interpret was seen.
    incomplete: bool,
    msgs: Vec<Msg>,
    anon: usize,
}

impl Acc {
    fn meta(&mut self, v: &Value) {
        if let Some(id) = v.get("sessionId").and_then(Value::as_str) {
            self.session_id.get_or_insert_with(|| id.to_string());
        }
        if let Some(t) = v.get("startTime").and_then(Value::as_str).and_then(crate::domain::parse_rfc3339) {
            self.start.get_or_insert(t);
        }
        if let Some(s) = v.get("summary").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            self.summary = title_from(s);
        }
        if v.get("kind").and_then(Value::as_str) == Some("subagent") {
            self.subagent = true;
        }
    }

    fn message(&mut self, v: &Value) {
        let role = match v.get("type").and_then(Value::as_str) {
            Some("user") => Some(Role::User),
            Some("gemini") => Some(Role::Assistant),
            Some("info" | "error" | "warning") => None,
            _ => return,
        };
        let text = v.get("content").map(content_text).unwrap_or_default();
        let model = (role == Some(Role::Assistant))
            .then(|| {
                v.get("model").and_then(Value::as_str).filter(|m| !m.is_empty() && m.len() < 100).map(|m| crate::sanitize::one_line(m, 100))
            })
            .flatten();
        let id = v.get("id").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| {
            self.anon += 1;
            format!("\u{0}anon{}", self.anon)
        });
        // A message re-written under the same id replaces the earlier one (upstream keeps a map keyed by id).
        match self.msgs.iter_mut().find(|m| m.id == id) {
            Some(m) => *m = Msg { id, role, text, model },
            None => self.msgs.push(Msg { id, role, text, model }),
        }
    }

    fn patch_one(&mut self, p: &Value) {
        let Some(id) = p.get("id").and_then(Value::as_str) else { return };
        if let Some(c) = p.get("content")
            && let Some(m) = self.msgs.iter_mut().find(|m| m.id == id)
        {
            m.text = content_text(c);
        }
    }

    fn patch(&mut self, p: &Value) {
        self.patch_one(p);
        for u in p.get("updates").and_then(Value::as_array).into_iter().flatten() {
            self.patch_one(u);
        }
        for id in p.get("removeIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            self.msgs.retain(|m| m.id != id);
        }
        if let Some(order) = p.get("orderIds").and_then(Value::as_array) {
            let order: Vec<&str> = order.iter().filter_map(Value::as_str).collect();
            let mut ordered: Vec<Msg> = Vec::new();
            for id in order {
                if let Some(i) = self.msgs.iter().position(|m| m.id == id) {
                    ordered.push(self.msgs.remove(i));
                }
            }
            // Upstream (v0.73.0 loader): messages not named stay first in their relative order, the named ones follow
            // in the given order, i.e. `orderIds` moves messages to the END.
            self.msgs.append(&mut ordered);
        }
    }

    fn rewind(&mut self, id: &str) {
        match self.msgs.iter().position(|m| m.id == id) {
            Some(i) => self.msgs.truncate(i),
            None => self.msgs.clear(),
        }
    }

    fn set(&mut self, v: &Value) {
        self.meta(v);
        if let Some(all) = v.get("messages").and_then(Value::as_array) {
            self.msgs.clear();
            for m in all {
                self.message(m);
            }
        }
    }

    /// Applies one JSONL record: metadata line, update line or message.
    fn record(&mut self, v: &Value) {
        if let Some(set) = v.get("$set") {
            self.set(set);
        } else if let Some(p) = v.get("$patch") {
            self.patch(p);
        } else if let Some(id) = v.get("$rewindTo").and_then(Value::as_str) {
            self.rewind(id);
        } else if v.as_object().is_some_and(|o| o.keys().any(|k| k.starts_with('$'))) {
            self.incomplete = true; // an update kind this adapter does not know
        } else if v.get("sessionId").is_some() && v.get("type").is_none() {
            self.meta(v);
        } else {
            self.message(v);
        }
    }
}

impl AgentAdapter for GeminiAdapter {
    fn capabilities(&self) -> &'static [Capability] {
        &[
            Capability::DetectInstallation,
            Capability::DiscoverSessions,
            Capability::ReadHistory,
            Capability::NewSession,
            Capability::ResumeSession,
            Capability::LiveMonitor,
        ]
    }
    fn launch_enabled(&self) -> bool {
        self.enabled.load(std::sync::atomic::Ordering::Relaxed)
    }
    fn set_launch_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, std::sync::atomic::Ordering::Relaxed);
    }
    fn display_name(&self) -> &'static str {
        "Gemini CLI"
    }
    fn process_names(&self) -> &'static [&'static str] {
        &["gemini.exe", "gemini"]
    }
    fn host_runtimes(&self) -> &'static [&'static str] {
        &["node.exe", "node"]
    }
    fn kind(&self) -> AgentId {
        GeminiAdapter::id()
    }
    fn detect_installation(&self) -> Installation {
        Installation { executable: self.exe().ok() }
    }
    /// Gemini CLI has no AgentTerm-visible profiles: authentication stays entirely native.
    fn discover_profiles(&self) -> Vec<Profile> {
        Vec::new()
    }
    fn storage_roots(&self) -> Vec<StorageRoot> {
        vec![self.root()]
    }
    fn accepts_depth(&self, depth: usize) -> bool {
        depth == 3 // <slug>/chats/<file>; subagent chats live one level deeper and are not conversations
    }

    fn discover_sessions(&self) -> Vec<SessionFile> {
        let root = self.root();
        let mut out = Vec::new();
        let Ok(slugs) = std::fs::read_dir(&root.path) else { return out };
        for slug in slugs.flatten().take(10_000) {
            if !slug.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let Ok(chats) = std::fs::read_dir(slug.path().join("chats")) else { continue };
            for f in chats.flatten().take(50_000) {
                let p = f.path();
                if is_session_file(&p)
                    && let Some(file) = make_file(p, &root)
                {
                    out.push(file);
                }
            }
        }
        out
    }

    fn file_for_path(&self, path: &Path) -> Option<SessionFile> {
        if !is_session_file(path) {
            return None;
        }
        let root = self.root();
        let depth = path.strip_prefix(&root.path).ok()?.components().count();
        self.accepts_depth(depth).then(|| make_file(path.to_path_buf(), &root)).flatten()
    }

    fn read_session(&self, file: &SessionFile, content: Content) -> Result<Option<Parsed>> {
        let mut acc = Acc::default();
        let what = format!("reading {}", file.path.display());
        if file.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
            // Legacy single-document layout: {sessionId, startTime, summary, messages: [...]}.
            if std::fs::metadata(&file.path).map_err(crate::error::io_err(what.clone()))?.len() > MAX_LEGACY_BYTES {
                return Ok(None);
            }
            let text = std::fs::read_to_string(&file.path).map_err(crate::error::io_err(what.clone()))?;
            let Ok(v) = serde_json::from_str::<Value>(&text) else { return Ok(None) };
            acc.meta(&v);
            for m in v.get("messages").and_then(Value::as_array).into_iter().flatten() {
                acc.message(m);
            }
        } else {
            crate::agents::jsonl::for_each_line(&file.path, 1 << 20, |line| {
                if let Ok(v) = serde_json::from_slice::<Value>(line) {
                    acc.record(&v); // corrupt or partial lines are skipped
                }
                true
            })
            .map_err(crate::error::io_err(what))?;
        }
        let msgs: Vec<&Msg> = acc.msgs.iter().filter(|m| m.role.is_some() && !m.text.trim().is_empty()).collect();
        let count = msgs.len() as u32;
        if acc.subagent || (count == 0 && !acc.incomplete) {
            return Ok(None);
        }
        let mut col = Collector::new(if acc.incomplete { Content::None } else { content });
        for m in &msgs {
            if let Some(r) = m.role {
                col.push(r, &m.text);
            }
        }
        let title = acc.summary.clone().or_else(|| msgs.iter().find(|m| m.role == Some(Role::User)).and_then(|m| title_from(&m.text)));
        let title = if acc.incomplete { Some(format!("(incomplete) {}", title.unwrap_or_default()).trim().to_string()) } else { title };
        let model = msgs.iter().rev().find_map(|m| m.model.clone());
        let Some(native_id) = acc.session_id.filter(|id| valid_native_id(id)) else { return Ok(None) };
        let slug_dir = file.path.parent().and_then(Path::parent);
        let cwd = slug_dir.and_then(|d| self.project_root(d));
        let session = Session {
            // The project directory is part of the identity: the same session id under two projects never merges.
            internal_id: format!(
                "gemini:{}:{native_id}",
                short_hash(&slug_dir.map(|d| d.to_string_lossy().into_owned()).unwrap_or_default())
            ),
            agent: GeminiAdapter::id(),
            native_id,
            profile_id: None,
            title,
            project_name: project_name(cwd.as_deref()),
            working_directory: cwd,
            source_path: file.path.clone(),
            created_at: acc.start,
            updated_at: file.mtime_secs(),
            message_count: count,
            archived: false,
            favorite: false,
            alias: None,
            tags: Vec::new(),
            provider: None,
            model,
        };
        Ok(Some(Parsed { session, messages: col.finish() }))
    }

    fn create_resume_launch_spec(&self, req: &ResumeRequest) -> Result<LaunchSpec> {
        if !valid_native_id(&req.native_id) {
            return Err(Error::Invalid(format!("invalid session id: {:?}", req.native_id)));
        }
        // Gemini resolves --resume inside the project of the current directory, so the directory is mandatory.
        let Some(dir) = &req.cwd else {
            return Err(Error::Invalid("Gemini CLI resumes sessions per project directory; the directory is unknown".into()));
        };
        require_dir(dir)?;
        Ok(base_spec(self.exe()?, vec![OsString::from("--resume"), OsString::from(&req.native_id)], Some(dir.clone()), "Gemini CLI".into()))
    }

    fn create_new_session_launch_spec(&self, dir: &Path, _profile: Option<&Profile>) -> Result<LaunchSpec> {
        require_dir(dir)?;
        Ok(base_spec(self.exe()?, Vec::new(), Some(dir.to_path_buf()), "Gemini CLI".into()))
    }

    fn validate_capabilities(&self) -> Vec<String> {
        // Contracts were verified from upstream source, not by running the tool; nothing is spawned here.
        if self.exe().is_err() { vec!["gemini executable not found".into()] } else { Vec::new() }
    }

    fn resume_issue(&self, session: &Session, _profiles: &[Profile]) -> Option<ResumeIssue> {
        dir_issue(session)
    }
}
