//! OpenAI Codex CLI adapter (`~/.codex/sessions/**/rollout-*.jsonl` and zstd-compressed `rollout-*.jsonl.zst`).
use super::*;
use crate::config::Config;
use crate::platform::{find_executable, home_dir, short_hash};
use crate::profiles::{configured_profiles, default_profile};
use serde_json::Value;
use std::collections::HashMap;
use std::ffi::OsString;

pub struct CodexAdapter {
    exe_override: Option<PathBuf>,
    enabled: std::sync::atomic::AtomicBool,
    home: PathBuf,
    home_is_override: bool,
    profiles: Vec<Profile>,
    /// Native thread names per Codex home, reloaded only when `session_index.jsonl` changes.
    names: std::sync::Mutex<HashMap<PathBuf, NamesEntry>>,
}

type NamesEntry = (Option<(std::time::SystemTime, u64)>, std::sync::Arc<HashMap<String, String>>);

impl CodexAdapter {
    /// Every Codex home this adapter reads (default or overridden home, then profile homes).
    fn homes(&self) -> Vec<PathBuf> {
        let mut v = vec![self.home.clone()];
        v.extend(self.profiles.iter().filter_map(|p| p.config_dir.clone()));
        v
    }

    fn names_for(&self, home: &Path) -> std::sync::Arc<HashMap<String, String>> {
        let stamp = std::fs::metadata(home.join("session_index.jsonl")).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        let mut cache = self.names.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((s, map)) = cache.get(home)
            && *s == stamp
        {
            return map.clone();
        }
        let map = std::sync::Arc::new(super::codex_native::thread_names(home));
        cache.insert(home.to_path_buf(), (stamp, map.clone()));
        map
    }

    pub fn new(cfg: &Config) -> Self {
        let (home, home_is_override) = if let Some(h) = std::env::var_os("CODEX_HOME").filter(|v| !v.is_empty()) {
            (PathBuf::from(h), false)
        } else if let Some(h) = cfg.agents.codex.home.clone() {
            (h, true)
        } else {
            (home_dir().unwrap_or_default().join(".codex"), false)
        };
        CodexAdapter {
            exe_override: cfg.agent_executable(AgentId::CODEX),
            enabled: std::sync::atomic::AtomicBool::new(cfg.agent_enabled(AgentId::CODEX)),
            home,
            home_is_override,
            profiles: configured_profiles(cfg, AgentId::CODEX),
            names: Default::default(),
        }
    }

    fn exe(&self) -> Result<PathBuf> {
        self.exe_override.clone().filter(|p| p.is_file()).or_else(|| find_executable("codex")).ok_or(Error::AgentMissing("codex"))
    }

    fn env_for(&self, profile: Option<&Profile>) -> Vec<(String, String)> {
        let dir = profile.and_then(|p| p.config_dir.clone());
        dir.map(|d| vec![("CODEX_HOME".to_string(), d.to_string_lossy().into_owned())]).unwrap_or_default()
    }

    fn roots_for(home: &Path, profile_id: &str) -> Vec<StorageRoot> {
        vec![
            StorageRoot { path: home.join("sessions"), archived: false, profile_id: Some(profile_id.into()) },
            StorageRoot { path: home.join("archived_sessions"), archived: true, profile_id: Some(profile_id.into()) },
        ]
    }
}

fn message_text(payload: &Value) -> String {
    let Some(items) = payload.get("content").and_then(Value::as_array) else { return String::new() };
    items.iter().filter_map(|i| i.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n")
}

impl AgentAdapter for CodexAdapter {
    fn capabilities(&self) -> &'static [super::Capability] {
        super::Capability::FULL
    }
    fn launch_enabled(&self) -> bool {
        self.enabled.load(std::sync::atomic::Ordering::Relaxed)
    }
    fn set_launch_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, std::sync::atomic::Ordering::Relaxed);
    }
    fn display_name(&self) -> &'static str {
        "Codex"
    }
    fn color(&self) -> crate::domain::AgentColor {
        crate::domain::AgentColor::Cyan
    }
    fn process_names(&self) -> &'static [&'static str] {
        &["codex.exe", "codex"]
    }
    fn host_runtimes(&self) -> &'static [&'static str] {
        &["node.exe", "node", "bun.exe", "bun"]
    }

    fn kind(&self) -> AgentId {
        AgentId::CODEX
    }

    fn detect_installation(&self) -> Installation {
        Installation { executable: self.exe().ok() }
    }

    fn discover_profiles(&self) -> Vec<Profile> {
        let mut v = vec![default_profile(AgentId::CODEX, self.home_is_override.then(|| self.home.clone()))];
        v.extend(self.profiles.iter().cloned());
        v
    }

    fn storage_roots(&self) -> Vec<StorageRoot> {
        let mut roots = Self::roots_for(&self.home, "codex_default");
        for p in &self.profiles {
            if let Some(d) = &p.config_dir {
                roots.extend(Self::roots_for(d, &p.id));
            }
        }
        roots
    }

    fn reads_zstd(&self) -> bool {
        true
    }

    fn accepts_depth(&self, depth: usize) -> bool {
        (1..=6).contains(&depth)
    }

    fn discover_sessions(&self) -> Vec<SessionFile> {
        let mut out = Vec::new();
        for root in self.storage_roots() {
            let mut paths = Vec::new();
            walk_sessions(&root.path, 5, true, &mut paths);
            out.extend(paths.into_iter().filter_map(|p| make_file(p, &root)));
        }
        out
    }

    fn native_titles(&self) -> HashMap<String, String> {
        let mut all = HashMap::new();
        for home in self.homes() {
            all.extend(self.names_for(&home).iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        all
    }

    fn native_times(&self) -> HashMap<String, super::NativeTimes> {
        let mut all = HashMap::new();
        for home in self.homes() {
            all.extend(super::codex_native::thread_times(&home));
        }
        all
    }

    fn native_audit(&self) -> Option<super::NativeAudit> {
        super::codex_native::audit(&self.home)
    }

    fn read_session(&self, file: &SessionFile, content: Content) -> Result<Option<Parsed>> {
        let mut native_id: Option<String> = None;
        let mut cwd: Option<PathBuf> = None;
        let mut created: Option<i64> = None;
        let mut title: Option<String> = None;
        let mut count: u32 = 0;
        let mut auxiliary = false;
        let mut first = true;
        let mut col = Collector::new(content);

        crate::agents::jsonl::for_each_line(&file.path, 1 << 20, |line| {
            let is_meta = first && crate::agents::jsonl::may_contain_any(line, &[b"session_meta"]);
            let is_msg = crate::agents::jsonl::may_contain_any(line, &[b"message"]);
            first = false;
            if !is_meta && !is_msg {
                return true;
            }
            let Ok(v) = serde_json::from_slice::<Value>(line) else { return true };
            let Some(payload) = v.get("payload") else { return true };
            match v.get("type").and_then(Value::as_str) {
                Some("session_meta") => {
                    native_id = payload.get("id").and_then(Value::as_str).map(str::to_string);
                    cwd = payload.get("cwd").and_then(Value::as_str).filter(|s| !s.is_empty()).map(PathBuf::from);
                    created = payload.get("timestamp").and_then(Value::as_str).and_then(crate::domain::parse_rfc3339);
                    // Subagent/auxiliary threads record a structured source.
                    if let Some(src) = payload.get("source").filter(|s| s.is_object()) {
                        auxiliary = src.get("subagent").is_some() || src.get("sub_agent").is_some();
                    }
                }
                Some("response_item") if payload.get("type").and_then(Value::as_str) == Some("message") => {
                    let role = match payload.get("role").and_then(Value::as_str) {
                        Some("user") => Role::User,
                        Some("assistant") => Role::Assistant,
                        _ => return true,
                    };
                    let text = message_text(payload);
                    if text.trim().is_empty() || (role == Role::User && is_injected(&text)) {
                        return true;
                    }
                    count += 1;
                    if role == Role::User && title.is_none() {
                        title = title_from(&text);
                    }
                    col.push(role, &text);
                }
                _ => {}
            }
            true
        })
        .map_err(crate::error::io_err(format!("reading {}", file.path.display())))?;

        if auxiliary || count == 0 {
            // Subagent threads and conversations without any message are not resumable sessions.
            return Ok(None);
        }
        let native_id = native_id
            .or_else(|| {
                let stem = file.path.file_stem()?.to_string_lossy().into_owned();
                let stem = stem.strip_suffix(".jsonl").map(str::to_string).unwrap_or(stem);
                stem.get(stem.len().checked_sub(36)?..).map(str::to_string)
            })
            .filter(|id| valid_native_id(id));
        let Some(native_id) = native_id else { return Ok(None) };
        // A name Codex recorded itself (rename) beats the first prompt.
        let title = file.root.path.parent().and_then(|home| self.names_for(home).get(&native_id).cloned()).or(title);
        let session = Session {
            internal_id: format!("codex:{}:{native_id}", short_hash(&file.root.path.to_string_lossy())),
            agent: AgentId::CODEX,
            native_id,
            profile_id: file.root.profile_id.clone(),
            title,
            project_name: project_name(cwd.as_deref()),
            working_directory: cwd,
            source_path: file.path.clone(),
            created_at: created,
            updated_at: file.mtime_secs(),
            message_count: count,
            archived: file.root.archived,
            favorite: false,
            alias: None,
            tags: Vec::new(),
            provider: None,
            model: None,
        };
        Ok(Some(Parsed { session, messages: col.finish() }))
    }

    fn create_resume_launch_spec(&self, req: &ResumeRequest) -> Result<LaunchSpec> {
        if !valid_native_id(&req.native_id) {
            return Err(Error::Invalid(format!("invalid session id: {:?}", req.native_id)));
        }
        if let Some(d) = &req.cwd {
            require_dir(d)?;
        }
        let mut spec =
            base_spec(self.exe()?, vec![OsString::from("resume"), OsString::from(&req.native_id)], req.cwd.clone(), "Codex".into());
        spec.env = self.env_for(req.profile.as_ref());
        Ok(spec)
    }

    fn create_new_session_launch_spec(&self, dir: &Path, profile: Option<&Profile>) -> Result<LaunchSpec> {
        require_dir(dir)?;
        let mut spec = base_spec(self.exe()?, Vec::new(), Some(dir.to_path_buf()), "Codex".into());
        spec.env = self.env_for(profile);
        Ok(spec)
    }

    fn validate_capabilities(&self) -> Vec<String> {
        let Ok(exe) = self.exe() else { return vec!["codex executable not found".into()] };
        match run_help(&exe, &["resume", "--help"]) {
            Some(h) if h.contains("SESSION_ID") => Vec::new(),
            Some(_) => vec!["`codex resume --help` does not mention SESSION_ID; resume syntax may have changed".into()],
            None => vec!["`codex resume --help` failed".into()],
        }
    }

    fn resume_issue(&self, session: &Session, _profiles: &[Profile]) -> Option<ResumeIssue> {
        if session.archived {
            return Some(ResumeIssue::ArchivedSession);
        }
        dir_issue(session)
    }
}
