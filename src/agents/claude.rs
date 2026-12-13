//! Anthropic Claude Code adapter (`<config>/projects/<encoded-cwd>/<session>.jsonl`).
use super::*;
use crate::config::Config;
use crate::platform::{find_executable, home_dir, short_hash};
use crate::profiles::{claude_swap_profiles, configured_profiles, default_profile};
use serde_json::Value;
use std::ffi::OsString;

pub struct ClaudeAdapter {
    exe_override: Option<PathBuf>,
    enabled: std::sync::atomic::AtomicBool,
    home: PathBuf,
    home_is_override: bool,
    configured: Vec<Profile>,
    swap: Vec<Profile>,
}

impl ClaudeAdapter {
    pub fn new(cfg: &Config) -> Self {
        let (home, home_is_override) = if let Some(h) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
            (PathBuf::from(h), false)
        } else if let Some(h) = cfg.agents.claude.home.clone() {
            (h, true)
        } else {
            (home_dir().unwrap_or_default().join(".claude"), false)
        };
        ClaudeAdapter {
            exe_override: cfg.agent_executable(AgentId::CLAUDE),
            enabled: std::sync::atomic::AtomicBool::new(cfg.agent_enabled(AgentId::CLAUDE)),
            home,
            home_is_override,
            configured: configured_profiles(cfg, AgentId::CLAUDE),
            swap: claude_swap_profiles(),
        }
    }

    /// Replaces the claude-swap accounts (used by tests and explicit configuration).
    pub fn with_swap_profiles(mut self, swap: Vec<Profile>) -> Self {
        self.swap = swap;
        self
    }

    fn exe(&self) -> Result<PathBuf> {
        self.exe_override.clone().filter(|p| p.is_file()).or_else(|| find_executable("claude")).ok_or(Error::AgentMissing("claude"))
    }

    fn swap(&self) -> &[Profile] {
        &self.swap
    }

    /// Attributes a session to a profile using the recorded owner organization.
    fn profile_for(&self, root: &StorageRoot, owner: Option<&str>) -> Option<String> {
        if root.profile_id.as_deref().is_some_and(|p| p != "claude_default") {
            return root.profile_id.clone();
        }
        let swap = self.swap();
        if swap.is_empty() {
            return Some("claude_default".into());
        }
        let owner = owner?;
        swap.iter().find(|p| p.owner_key.as_deref() == Some(owner)).map(|p| p.id.clone())
    }
}

/// Extracts plain text from a Claude message `content` (string or blocks).
fn content_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter(|i| i.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|i| i.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Record types this adapter understands; a line without any of these words cannot be one of them.
const TYPE_WORDS: [&[u8]; 5] = [b"user", b"assistant", b"ai-title", b"custom-title", b"session-owner"];

impl AgentAdapter for ClaudeAdapter {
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
        "Claude"
    }
    fn color(&self) -> crate::domain::AgentColor {
        crate::domain::AgentColor::Orange
    }
    fn process_names(&self) -> &'static [&'static str] {
        &["claude.exe", "claude"]
    }
    fn host_runtimes(&self) -> &'static [&'static str] {
        &["node.exe", "node", "bun.exe", "bun"]
    }

    fn kind(&self) -> AgentId {
        AgentId::CLAUDE
    }

    fn detect_installation(&self) -> Installation {
        Installation { executable: self.exe().ok() }
    }

    fn discover_profiles(&self) -> Vec<Profile> {
        let mut v = vec![default_profile(AgentId::CLAUDE, self.home_is_override.then(|| self.home.clone()))];
        v.extend(self.swap().iter().cloned());
        v.extend(self.configured.iter().cloned());
        v
    }

    fn storage_roots(&self) -> Vec<StorageRoot> {
        let mut roots = vec![StorageRoot { path: self.home.join("projects"), archived: false, profile_id: Some("claude_default".into()) }];
        for p in &self.configured {
            if let Some(d) = &p.config_dir {
                roots.push(StorageRoot { path: d.join("projects"), archived: false, profile_id: Some(p.id.clone()) });
            }
        }
        roots
    }

    fn accepts_depth(&self, depth: usize) -> bool {
        depth == 2
    }

    fn discover_sessions(&self) -> Vec<SessionFile> {
        let mut out = Vec::new();
        for root in self.storage_roots() {
            let Ok(rd) = std::fs::read_dir(&root.path) else { continue };
            for proj in rd.flatten() {
                // Only top-level files: subagent transcripts live in nested directories.
                let Ok(ft) = proj.file_type() else { continue };
                if ft.is_symlink() || !ft.is_dir() {
                    continue;
                }
                let Ok(files) = std::fs::read_dir(proj.path()) else { continue };
                for f in files.flatten() {
                    let p = f.path();
                    if f.file_type().is_ok_and(|t| t.is_file()) && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("jsonl")) {
                        out.extend(make_file(p, &root));
                    }
                }
            }
        }
        out
    }

    fn read_session(&self, file: &SessionFile, content: Content) -> Result<Option<Parsed>> {
        let Some(native_id) = file.path.file_stem().map(|s| s.to_string_lossy().into_owned()).filter(|s| valid_native_id(s)) else {
            return Ok(None);
        };
        let mut cwd: Option<PathBuf> = None;
        let mut created: Option<i64> = None;
        let mut ai_title: Option<String> = None;
        let mut custom_title: Option<String> = None;
        let mut first_prompt: Option<String> = None;
        let mut owner: Option<String> = None;
        let mut count: u32 = 0;
        let mut col = Collector::new(content);

        crate::agents::jsonl::for_each_line(&file.path, 1 << 20, |line| {
            if !crate::agents::jsonl::may_contain_any(line, &TYPE_WORDS) {
                return true;
            }
            let Ok(v) = serde_json::from_slice::<Value>(line) else { return true };
            let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
            if v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
                return true;
            }
            if cwd.is_none() {
                cwd = v.get("cwd").and_then(Value::as_str).filter(|s| !s.is_empty()).map(PathBuf::from);
            }
            if created.is_none() {
                created = v.get("timestamp").and_then(Value::as_str).and_then(crate::domain::parse_rfc3339);
            }
            match ty {
                "ai-title" => ai_title = v.get("aiTitle").and_then(Value::as_str).and_then(title_from).or(ai_title.take()),
                "custom-title" => custom_title = v.get("customTitle").and_then(Value::as_str).and_then(title_from).or(custom_title.take()),
                "session-owner" => owner = v.get("organizationUuid").and_then(Value::as_str).map(str::to_string).or(owner.take()),
                "user" | "assistant" => {
                    if v.get("isMeta").and_then(Value::as_bool) == Some(true) {
                        return true;
                    }
                    let role = if ty == "user" { Role::User } else { Role::Assistant };
                    let text = v.get("message").and_then(|m| m.get("content")).map(content_text).unwrap_or_default();
                    if text.trim().is_empty() || (role == Role::User && is_injected(&text)) {
                        return true;
                    }
                    count += 1;
                    if role == Role::User && first_prompt.is_none() {
                        first_prompt = title_from(&text);
                    }
                    col.push(role, &text);
                }
                _ => {}
            }
            true
        })
        .map_err(crate::error::io_err(format!("reading {}", file.path.display())))?;

        if count == 0 {
            return Ok(None);
        }
        let session = Session {
            internal_id: format!("claude:{}:{native_id}", short_hash(&file.root.path.to_string_lossy())),
            agent: AgentId::CLAUDE,
            profile_id: self.profile_for(&file.root, owner.as_deref()),
            native_id,
            title: custom_title.or(ai_title).or(first_prompt),
            project_name: project_name(cwd.as_deref()),
            working_directory: cwd,
            source_path: file.path.clone(),
            created_at: created,
            updated_at: file.mtime_secs(),
            message_count: count,
            archived: false,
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
            base_spec(self.exe()?, vec![OsString::from("--resume"), OsString::from(&req.native_id)], req.cwd.clone(), "Claude".into());
        spec.env = req
            .profile
            .as_ref()
            .and_then(|p| p.config_dir.clone())
            .map(|d| vec![("CLAUDE_CONFIG_DIR".to_string(), d.to_string_lossy().into_owned())])
            .unwrap_or_default();
        Ok(spec)
    }

    fn create_new_session_launch_spec(&self, dir: &Path, profile: Option<&Profile>) -> Result<LaunchSpec> {
        require_dir(dir)?;
        let mut spec = base_spec(self.exe()?, Vec::new(), Some(dir.to_path_buf()), "Claude".into());
        spec.env = profile
            .and_then(|p| p.config_dir.clone())
            .map(|d| vec![("CLAUDE_CONFIG_DIR".to_string(), d.to_string_lossy().into_owned())])
            .unwrap_or_default();
        Ok(spec)
    }

    fn validate_capabilities(&self) -> Vec<String> {
        let Ok(exe) = self.exe() else { return vec!["claude executable not found".into()] };
        match run_help(&exe, &["--help"]) {
            Some(h) if h.contains("--resume") => Vec::new(),
            Some(_) => vec!["`claude --help` does not list --resume; resume syntax may have changed".into()],
            None => vec!["`claude --help` failed".into()],
        }
    }

    fn resume_issue(&self, session: &Session, profiles: &[Profile]) -> Option<ResumeIssue> {
        if let Some(i) = dir_issue(session) {
            return Some(i);
        }
        // Sessions are shared across claude-swap accounts; never switch credentials silently.
        let swap: Vec<&Profile> = profiles.iter().filter(|p| p.id.starts_with("claude_swap_")).collect();
        let active = swap.iter().find(|p| p.active)?;
        match session.profile_id.as_deref() {
            Some(id) if id == active.id => None,
            Some(id) => {
                let owner = swap.iter().find(|p| p.id == id).map(|p| p.label.clone()).unwrap_or_else(|| id.to_string());
                Some(ResumeIssue::ProfileMismatch { owner, active: active.label.clone() })
            }
            None => Some(ResumeIssue::UnknownOwnership { active: active.label.clone() }),
        }
    }
}
