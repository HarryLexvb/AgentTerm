//! Agents view: discovery runs on a worker thread, results arrive as a message; enablement and executable paths are
//! written to AgentTerm's own config only. Nothing here touches agent installations, histories or credentials.
use super::*;
use crate::agents::Capability;
use crate::discovery::{self, AgentPrefs, AgentReport, Functional, Inputs, Limits, SearchEnv, VersionCache};
use std::sync::atomic::Ordering;

fn capability_label(c: Capability) -> &'static str {
    match c {
        Capability::DetectInstallation => "detect installation",
        Capability::Profiles => "profiles",
        Capability::DiscoverSessions => "discover sessions",
        Capability::ReadHistory => "read history",
        Capability::NewSession => "new session",
        Capability::ResumeSession => "resume",
        Capability::DeleteSession => "delete conversations",
        Capability::LiveMonitor => "live monitor",
    }
}

impl App {
    fn functional_list(&self) -> Vec<(AgentId, &'static [Capability])> {
        self.adapters.iter().map(|a| (a.kind(), a.capabilities())).collect()
    }

    /// The built-in catalog plus the approved declarative integrations.
    fn catalog(&self) -> Vec<discovery::Descriptor> {
        let mut v = discovery::CATALOG.to_vec();
        v.extend(
            self.adapters.iter().filter_map(|a| a.custom_descriptor()).filter(|d| !v.iter().any(|c| c.id == d.id)).collect::<Vec<_>>(),
        );
        v
    }

    fn prefs_fn(&self) -> impl Fn(AgentId) -> AgentPrefs + Sync + use<> {
        let cfg = self.cfg.clone();
        // A manifest may name an absolute executable path, which a catalog lookup by name cannot find.
        let custom: Vec<(AgentId, PathBuf)> = self
            .adapters
            .iter()
            .filter(|a| a.custom_descriptor().is_some())
            .filter_map(|a| Some((a.kind(), a.detect_installation().executable?)))
            .collect();
        move |id| AgentPrefs {
            executable: cfg.agent_executable(id).or_else(|| custom.iter().find(|(a, _)| *a == id).map(|(_, p)| p.clone())),
            enabled: cfg.agent_enabled(id),
        }
    }

    /// Starts discovery on a worker thread unless one is already running (one refresh at a time).
    pub fn start_discovery(&mut self, manual: bool) {
        if self.discovering {
            if manual {
                self.info("Agent discovery is already running.");
            }
            return;
        }
        self.discovering = true;
        self.discovery_started = true;
        self.discovery_cancel.store(false, Ordering::SeqCst);
        if manual {
            self.info("Refreshing agents...");
        }
        let (tx, cancel, cache, previous) =
            (self.tx.clone(), self.discovery_cancel.clone(), self.discovery_cache.clone(), self.agents.clone());
        let functional = self.functional_list();
        let catalog = self.catalog();
        let prefs = self.prefs_fn();
        let env_override = self.discovery_env.clone();
        std::thread::spawn(move || {
            // Tests inject a fixed environment; otherwise the persistent Windows PATH is read here, off the UI thread.
            let env = env_override.unwrap_or_else(SearchEnv::from_system);
            let inp = Inputs {
                catalog: &catalog,
                prefs: &prefs,
                functional: Functional(&functional),
                env,
                limits: Limits::default(),
                previous: &previous,
                now: crate::registry::now_secs(),
            };
            let (reports, cache) = discovery::discover(&inp, &cache, &cancel);
            let _ = tx.send(Msg::Agents(reports, cache));
        });
    }

    pub(super) fn discovery_done(&mut self, reports: Vec<AgentReport>, cache: VersionCache) {
        self.discovering = false;
        // Keep the preference shown in the list in step with the current config (it may have changed meanwhile).
        self.agents = reports;
        for r in &mut self.agents {
            r.enabled = self.cfg.agent_enabled(r.id);
        }
        self.discovery_cache = cache;
        self.reload_agent_counts();
        let found = self.agents.iter().filter(|r| r.install.is_found()).count();
        let problems: Vec<String> = self
            .agents
            .iter()
            .filter(|r| !r.errors.is_empty() && r.install.is_found())
            .map(|r| format!("{}: {}", r.display, r.errors[0]))
            .collect();
        if problems.is_empty() {
            self.info(format!("Agents refreshed: {found} of {} recognized tools found.", self.agents.len()));
        } else {
            self.error(format!("Agents refreshed ({found} found); {} problem(s), first: {}", problems.len(), problems[0]));
        }
        self.aux_sel = self.aux_sel.min(self.agents.len().saturating_sub(1));
    }

    fn reload_agent_counts(&mut self) {
        self.agent_counts = self.agents.iter().map(|r| (r.id, self.store.count_for(r.id))).collect();
    }

    pub(super) fn reload_agents(&mut self) {
        if self.agents.is_empty() {
            let prefs = self.prefs_fn();
            let f = self.functional_list();
            self.agents = discovery::pending(&self.catalog(), &prefs, &Functional(&f));
        }
        self.reload_agent_counts();
        if !self.discovery_started {
            self.start_discovery(false);
        }
        self.aux_sel = self.aux_sel.min(self.agents.len().saturating_sub(1));
    }

    pub fn selected_agent(&self) -> Option<&AgentReport> {
        (self.view == View::Agents).then(|| self.agents.get(self.aux_sel)).flatten()
    }

    /// Keys of the Agents view. Returns true when consumed.
    pub(super) fn agents_key(&mut self, k: KeyEvent) -> bool {
        match k.code {
            KeyCode::Char('r') => self.start_discovery(true),
            KeyCode::Char('e') | KeyCode::Char(' ') => self.toggle_agent_enabled(),
            KeyCode::Enter | KeyCode::Char('i') => self.agent_details(),
            KeyCode::Char('p') => self.open_agent_path(),
            KeyCode::Char('h') => self.agent_history(),
            KeyCode::Char('n') => self.agent_new(),
            _ => return false,
        }
        true
    }

    pub fn toggle_agent_enabled(&mut self) {
        let Some(r) = self.selected_agent().cloned() else { return };
        let enable = !self.cfg.agent_enabled(r.id);
        match crate::settings::save_agent_enabled(&self.paths.config_file, r.id, enable) {
            Ok(cfg) => {
                self.cfg = cfg;
                for a in self.adapters.iter().filter(|a| a.kind() == r.id) {
                    a.set_launch_enabled(enable);
                }
                if let Some(x) = self.agents.iter_mut().find(|x| x.id == r.id) {
                    x.enabled = enable;
                }
                self.info(if enable {
                    format!("{} enabled. Only AgentTerm's setting changed.", r.display)
                } else {
                    format!("{} disabled: AgentTerm will not launch it (histories and the installed tool are untouched).", r.display)
                });
            }
            Err(e) => self.error(format!("Could not save: {e}")),
        }
    }

    pub fn agent_history(&mut self) {
        let Some(r) = self.selected_agent().cloned() else { return };
        if !r.functional {
            self.error(format!("{} is discovery only: AgentTerm has no history adapter for it yet.", r.display));
        } else if r.id == AgentId::CODEX {
            self.set_view(View::Codex);
        } else if r.id == AgentId::CLAUDE {
            self.set_view(View::Claude);
        } else {
            self.show_agent_history(r.id);
        }
    }

    /// Opens the regular new-session dialog for an agent whose adapter declares NewSession.
    pub fn agent_new(&mut self) {
        let Some(r) = self.selected_agent().cloned() else { return };
        if !r.capabilities.contains(&Capability::NewSession) {
            self.error(format!("{} is discovery only: AgentTerm cannot start a session for it.", r.display));
        } else if !r.enabled {
            self.error(format!("{} is disabled in AgentTerm. Press e to enable it.", r.display));
        } else if let crate::discovery::Install::Incompatible(why) = &r.install {
            self.error(format!("{} was found but is not usable ({why}). Set its executable path with p.", r.display));
        } else {
            let dir = self.cwd.to_string_lossy().into_owned();
            self.dialog = Some(Dialog::NewSession { agent: r.id, dir, profile: None });
        }
    }

    pub fn open_agent_path(&mut self) {
        let Some(r) = self.selected_agent().cloned() else { return };
        let text = self.cfg.agent_executable(r.id).map(|p| p.display().to_string()).unwrap_or_default();
        self.dialog = Some(Dialog::AgentPath { agent: r.id, text });
    }

    pub(super) fn agent_path_key(&mut self, agent: AgentId, text: &mut String, k: KeyEvent) -> bool {
        match k.code {
            KeyCode::Esc => return false,
            KeyCode::Enter => {
                match crate::settings::save_agent_executable(&self.paths.config_file, agent, text) {
                    Ok(cfg) => {
                        self.cfg = cfg;
                        self.info("Executable path saved. Refreshing agents...");
                        self.start_discovery(false);
                    }
                    Err(e) => self.error(format!("Not saved: {e}")),
                }
                return false;
            }
            c => edit_text(text, c, k.modifiers),
        }
        true
    }

    pub fn agent_details(&mut self) {
        let Some(r) = self.selected_agent().cloned() else { return };
        let mut t = vec![format!("{} ({})", r.display, r.id)];
        t.push(format!(
            "Status: {}{}",
            r.install.label(),
            match &r.install {
                crate::discovery::Install::Unavailable(w) | crate::discovery::Install::Incompatible(w) => format!(" ({w})"),
                _ => String::new(),
            }
        ));
        t.push(format!("Executable: {}", r.exe.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "not found".into())));
        if let Some(s) = r.source {
            t.push(format!("Found through: {}", s.label()));
        }
        if let Some(d) = discovery::CATALOG.iter().find(|d| d.id == r.id.as_str()) {
            t.push(format!("Kind: {}", d.kind.label()));
        }
        t.push(format!("Version: {}", r.version.as_deref().unwrap_or("unknown")));
        t.push(format!("Enabled in AgentTerm: {}", if r.enabled { "yes" } else { "no" }));
        t.push("Authentication: unknown (AgentTerm never checks or reads credentials)".into());
        if r.capabilities.contains(&Capability::DiscoverSessions) {
            let caps: Vec<&str> = r.capabilities.iter().map(|c| capability_label(*c)).collect();
            t.push(format!("Adapter: functional. Capabilities: {}", caps.join(", ")));
            t.push(format!("Indexed sessions: {}", self.agent_counts.get(&r.id).copied().unwrap_or(0)));
        } else if r.functional {
            let caps: Vec<&str> = r.capabilities.iter().map(|c| capability_label(*c)).collect();
            t.push(format!(
                "Adapter: launch only ({}). No history, resume, preview or deletion: no storage or resume contract is verified.",
                caps.join(", ")
            ));
        } else {
            t.push("Adapter: discovery only. No history, resume, preview or deletion for this tool: AgentTerm has no adapter that understands its files yet.".into());
        }
        t.push(match r.last_ok {
            Some(ts) => format!("Last detected: {} ago", crate::registry::fmt_age(crate::registry::now_secs() - ts)),
            None => "Last detected: never".into(),
        });
        for e in &r.errors {
            t.push(format!("Note: {e}"));
        }
        self.dialog = Some(Dialog::Info { title: "Agent details".into(), text: t.join("\n") });
    }
}
