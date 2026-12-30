//! Adapter for a user-approved declarative manifest (`crate::manifest`).
//!
//! Capabilities follow the manifest and nothing else: launch (new session) always, resume only when the manifest
//! gives resume arguments, history (discover/read/live monitor) only when it maps a JSONL format. It never
//! declares `DeleteSession`, so no deletion workflow can touch these histories.
use super::*;
use crate::config::Config;
use crate::manifest::{DirPolicy, HistorySpec, Manifest};
use crate::platform::short_hash;
use crate::profiles::default_profile;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;

/// Adapter trait methods return `&'static` data; each distinct string is leaked once per process (manifests are
/// capped at 16, and `build_adapters` runs repeatedly, so interning keeps this bounded).
pub(crate) fn intern(s: &str) -> &'static str {
    static TABLE: Mutex<Option<HashMap<String, &'static str>>> = Mutex::new(None);
    let mut t = TABLE.lock().unwrap_or_else(|e| e.into_inner());
    let map = t.get_or_insert_with(HashMap::new);
    if let Some(v) = map.get(s) {
        return v;
    }
    let leaked: &'static str = Box::leak(s.to_string().into_boxed_str());
    map.insert(s.to_string(), leaked);
    leaked
}

pub(crate) fn intern_slice(items: &[&str]) -> &'static [&'static str] {
    static TABLE: Mutex<Option<HashMap<String, &'static [&'static str]>>> = Mutex::new(None);
    let key = items.join("\u{1}");
    let mut t = TABLE.lock().unwrap_or_else(|e| e.into_inner());
    let map = t.get_or_insert_with(HashMap::new);
    if let Some(v) = map.get(&key) {
        return v;
    }
    let leaked: &'static [&'static str] = Box::leak(items.iter().map(|s| intern(s)).collect::<Vec<_>>().into_boxed_slice());
    map.insert(key, leaked);
    leaked
}

pub struct CustomAdapter {
    id: AgentId,
    manifest: Manifest,
    exe_override: Option<PathBuf>,
    enabled: std::sync::atomic::AtomicBool,
    /// The approval this adapter was registered under (user manifests only); verified byte for byte at launch.
    pinned: Option<crate::manifest::Approval>,
    caps: &'static [Capability],
}

impl CustomAdapter {
    pub fn new(manifest: Manifest, cfg: &Config) -> Result<CustomAdapter> {
        let id = manifest.agent_id()?;
        let mut caps = vec![Capability::DetectInstallation, Capability::NewSession];
        if manifest.resume.is_some() {
            caps.push(Capability::ResumeSession);
        }
        if manifest.history.is_some() {
            caps.extend([Capability::DiscoverSessions, Capability::ReadHistory, Capability::LiveMonitor]);
        }
        let caps: &'static [Capability] = {
            // One leaked slice per distinct capability set (at most a handful exist).
            static SETS: Mutex<Vec<&'static [Capability]>> = Mutex::new(Vec::new());
            let mut sets = SETS.lock().unwrap_or_else(|e| e.into_inner());
            match sets.iter().find(|s| **s == caps.as_slice()) {
                Some(s) => s,
                None => {
                    let leaked: &'static [Capability] = Box::leak(caps.into_boxed_slice());
                    sets.push(leaked);
                    leaked
                }
            }
        };
        Ok(CustomAdapter {
            id,
            exe_override: cfg.agent_executable(id),
            enabled: std::sync::atomic::AtomicBool::new(cfg.agent_enabled(id)),
            manifest,
            pinned: None,
            caps,
        })
    }

    /// Binds the adapter to the user's approval: launching re-verifies the executable's full content hash.
    pub fn pin(mut self, approval: crate::manifest::Approval) -> CustomAdapter {
        self.pinned = Some(approval);
        self
    }

    /// The executable to run. For approved user manifests it must still be exactly the approved file, so a binary
    /// swapped without a visible size or time change is caught right before it would start.
    fn launch_exe(&self) -> Result<PathBuf> {
        let exe = self.exe()?;
        if let Some(a) = &self.pinned
            && !a.still_matches(&exe)
        {
            return Err(Error::Launch(format!(
                "{} is not launched: its executable changed since you approved it. Review it and run `agentterm integrations approve {}`.",
                self.manifest.display_name, self.manifest.id
            )));
        }
        Ok(exe)
    }

    fn history(&self) -> Option<&HistorySpec> {
        self.manifest.history.as_ref()
    }

    fn exe(&self) -> Result<PathBuf> {
        self.exe_override
            .clone()
            .filter(|p| p.is_file())
            .or_else(|| self.manifest.resolve_executable())
            .ok_or_else(|| Error::Launch(format!("{} executable '{}' was not found", self.manifest.display_name, self.manifest.executable)))
    }

    fn cwd_for(&self, dir: Option<&Path>) -> Result<Option<PathBuf>> {
        match (self.manifest.working_directory, dir) {
            (DirPolicy::None, _) => Ok(None),
            (DirPolicy::Required, None) => Err(Error::Invalid(format!("{} needs a working directory", self.manifest.display_name))),
            (_, Some(d)) => {
                require_dir(d)?;
                Ok(Some(d.to_path_buf()))
            }
            (DirPolicy::Optional, None) => Ok(None),
        }
    }
}

fn pointer_str<'a>(v: &'a Value, p: &Option<String>) -> Option<&'a str> {
    v.pointer(p.as_deref()?).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

impl AgentAdapter for CustomAdapter {
    fn capabilities(&self) -> &'static [Capability] {
        self.caps
    }
    fn launch_enabled(&self) -> bool {
        self.enabled.load(std::sync::atomic::Ordering::Relaxed)
    }
    fn set_launch_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, std::sync::atomic::Ordering::Relaxed);
    }
    fn display_name(&self) -> &'static str {
        intern(self.manifest.display_name.trim())
    }
    fn process_names(&self) -> &'static [&'static str] {
        let name = Path::new(self.manifest.executable.trim()).file_name().and_then(|n| n.to_str()).unwrap_or_default().to_ascii_lowercase();
        intern_slice(&[name.as_str()])
    }
    fn kind(&self) -> AgentId {
        self.id
    }
    fn custom_descriptor(&self) -> Option<crate::discovery::Descriptor> {
        let exe = Path::new(self.manifest.executable.trim());
        let stem = exe.file_stem()?.to_str()?;
        let version: Vec<&str> = self.manifest.version_args.iter().map(String::as_str).collect();
        Some(crate::discovery::Descriptor {
            id: self.id.as_str(),
            kind: crate::discovery::ToolKind::Cli,
            display: self.display_name(),
            executables: intern_slice(&[stem]),
            npm_global: false,
            version_args: intern_slice(&version),
        })
    }
    fn detect_installation(&self) -> Installation {
        Installation { executable: self.exe().ok() }
    }
    fn discover_profiles(&self) -> Vec<Profile> {
        vec![default_profile(self.id, None)]
    }
    fn storage_roots(&self) -> Vec<StorageRoot> {
        self.history()
            .map(|h| {
                h.roots
                    .iter()
                    .map(|p| StorageRoot { path: p.clone(), archived: false, profile_id: Some(format!("{}_default", self.id)) })
                    .collect()
            })
            .unwrap_or_default()
    }
    fn discover_sessions(&self) -> Vec<SessionFile> {
        let mut out = Vec::new();
        for root in self.storage_roots() {
            let mut paths = Vec::new();
            walk_jsonl(&root.path, 4, &mut paths);
            out.extend(paths.into_iter().filter_map(|p| make_file(p, &root)));
        }
        out
    }

    fn read_session(&self, file: &SessionFile, content: Content) -> Result<Option<Parsed>> {
        let Some(h) = self.history() else { return Ok(None) };
        let (mut native_id, mut cwd, mut title, mut created, mut provider, mut model) =
            (None::<String>, None::<PathBuf>, None::<String>, None, None::<String>, None::<String>);
        let mut count = 0u32;
        let mut col = Collector::new(content);
        crate::agents::jsonl::for_each_line(&file.path, 1 << 20, |line| {
            let Ok(v) = serde_json::from_slice::<Value>(line) else { return true };
            native_id = native_id.take().or_else(|| pointer_str(&v, &h.id).map(str::to_string));
            cwd = cwd.take().or_else(|| pointer_str(&v, &h.cwd).map(PathBuf::from));
            title = title.take().or_else(|| pointer_str(&v, &h.title).and_then(title_from));
            created = created.or_else(|| pointer_str(&v, &h.created).and_then(crate::domain::parse_rfc3339));
            provider = provider.take().or_else(|| pointer_str(&v, &h.provider).map(|s| crate::sanitize::one_line(s, 60)));
            model = model.take().or_else(|| pointer_str(&v, &h.model).map(|s| crate::sanitize::one_line(s, 80)));
            let role = match v.pointer(&h.role).and_then(Value::as_str) {
                Some("user") => Role::User,
                Some("assistant") => Role::Assistant,
                _ => return true,
            };
            let Some(text) = v.pointer(&h.text).and_then(Value::as_str).filter(|t| !t.trim().is_empty()) else { return true };
            count += 1;
            if role == Role::User && title.is_none() {
                title = title_from(text);
            }
            col.push(role, text);
            true
        })
        .map_err(crate::error::io_err(format!("reading {}", file.path.display())))?;
        if count == 0 {
            return Ok(None);
        }
        let native_id =
            native_id.or_else(|| file.path.file_stem().map(|s| s.to_string_lossy().into_owned())).filter(|id| valid_native_id(id));
        let Some(native_id) = native_id else { return Ok(None) };
        let session = Session {
            internal_id: format!("{}:{}:{native_id}", self.id, short_hash(&file.root.path.to_string_lossy())),
            agent: self.id,
            native_id,
            profile_id: file.root.profile_id.clone(),
            title,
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
            provider,
            model,
        };
        Ok(Some(Parsed { session, messages: col.finish() }))
    }

    fn create_resume_launch_spec(&self, req: &ResumeRequest) -> Result<LaunchSpec> {
        let Some(r) = &self.manifest.resume else {
            return Err(Error::Invalid(format!("{} has no resume command in its manifest", self.manifest.display_name)));
        };
        if !valid_native_id(&req.native_id) {
            return Err(Error::Invalid(format!("invalid session id: {:?}", req.native_id)));
        }
        let cwd = self.cwd_for(req.cwd.as_deref())?;
        let args = Manifest::expand(&r.args, Some(&req.native_id), cwd.as_deref());
        Ok(base_spec(self.launch_exe()?, args, cwd, self.manifest.display_name.clone()))
    }

    fn create_new_session_launch_spec(&self, dir: &Path, _profile: Option<&Profile>) -> Result<LaunchSpec> {
        let cwd = self.cwd_for(Some(dir))?;
        let args = Manifest::expand(&self.manifest.new_session.args, None, cwd.as_deref());
        Ok(base_spec(self.launch_exe()?, args, cwd, self.manifest.display_name.clone()))
    }

    fn validate_capabilities(&self) -> Vec<String> {
        // Never runs the tool: a manifest cannot make AgentTerm execute anything beyond the approved launch.
        if self.exe().is_err() { vec![format!("{} executable not found", self.manifest.display_name)] } else { Vec::new() }
    }

    fn resume_issue(&self, session: &Session, _profiles: &[Profile]) -> Option<ResumeIssue> {
        dir_issue(session)
    }
}
