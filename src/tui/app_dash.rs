//! Dashboard: quick actions plus recent sessions, favorites, projects and workspaces. State and actions only;
//! drawing is in `ui`. Everything shown is loaded in `reload_dashboard` (never while rendering).
use super::*;
use crate::quick::{self, LastSession};
use crate::registry::{fmt_age, now_secs};

const RECENT_SESSIONS: usize = 6;
const FAVORITE_SESSIONS: usize = 4;
const MAX_WORKSPACES_SHOWN: usize = 6;

#[derive(Clone, Debug)]
pub enum DashItem {
    /// Non-selectable section title.
    Header(String),
    /// Non-selectable information line.
    Info(String),
    ResumeLast {
        agent: AgentId,
        label: String,
        ready: bool,
    },
    NewSession(AgentId),
    OpenHistory(Option<AgentId>),
    Workspace {
        id: String,
        label: String,
    },
    Session(Box<Session>),
    Project {
        dir: PathBuf,
        label: String,
    },
}

impl DashItem {
    pub fn selectable(&self) -> bool {
        !matches!(self, DashItem::Header(_) | DashItem::Info(_))
    }
}

impl App {
    /// Indices into `dash_items` of the selectable rows (what `aux_sel` indexes).
    pub fn dash_selectable(&self) -> Vec<usize> {
        self.dash_items.iter().enumerate().filter(|(_, i)| i.selectable()).map(|(n, _)| n).collect()
    }

    pub fn selected_dash(&self) -> Option<&DashItem> {
        let idx = *self.dash_selectable().get(self.aux_sel)?;
        self.dash_items.get(idx)
    }

    pub fn reload_dashboard(&mut self) {
        let mut items: Vec<DashItem> = Vec::new();
        let now = now_secs();
        // Status: sync, agents, profile.
        let agents: Vec<String> = self
            .adapters
            .iter()
            .map(|a| format!("{} {}", a.kind().label(), if a.detect_installation().executable.is_some() { "found" } else { "not found" }))
            .collect();
        items.push(DashItem::Info(format!("Sync: {} · {}", self.sync_state.label(), agents.join(" · "))));
        if let Some(p) = self.profiles.iter().find(|p| p.active) {
            items.push(DashItem::Info(format!("Active login: {} ({})", crate::sanitize::one_line(&p.label, 30), p.agent.label())));
        }
        items.push(DashItem::Header("Quick actions".into()));
        for agent in AgentId::BUILTIN {
            let (label, ready) = match quick::last_session(&self.store, &self.adapters, agent) {
                Ok(LastSession::Ready(s)) => (
                    format!(
                        "Resume last {}: {} · {} ago",
                        agent.label(),
                        crate::sanitize::one_line(s.display_title(), 40),
                        fmt_age((now - s.updated_at).max(0))
                    ),
                    true,
                ),
                Ok(LastSession::Blocked { session, reason }) => (
                    format!(
                        "Last {} session unavailable: {} - {}",
                        agent.label(),
                        crate::sanitize::one_line(session.display_title(), 30),
                        crate::sanitize::one_line(&reason, 80)
                    ),
                    false,
                ),
                Ok(LastSession::None) => (format!("Resume last {}: no sessions yet", agent.label()), false),
                Err(e) => (format!("Resume last {}: index unavailable ({e})", agent.label()), false),
            };
            items.push(DashItem::ResumeLast { agent, label, ready });
        }
        for agent in AgentId::BUILTIN {
            items.push(DashItem::NewSession(agent));
        }
        items.push(DashItem::OpenHistory(Some(AgentId::CODEX)));
        items.push(DashItem::OpenHistory(Some(AgentId::CLAUDE)));
        items.push(DashItem::OpenHistory(None));

        if !self.workspaces.items.is_empty() {
            items.push(DashItem::Header("Saved workspaces".into()));
            for w in self.workspaces.items.iter().take(MAX_WORKSPACES_SHOWN) {
                items.push(DashItem::Workspace {
                    id: w.id.clone(),
                    label: format!("{} · {}", crate::sanitize::one_line(&w.name, 40), w.layout.label()),
                });
            }
        }
        let favorites =
            self.store.query(&Filter { favorites_only: true, limit: FAVORITE_SESSIONS, ..Default::default() }).unwrap_or_default();
        if !favorites.is_empty() {
            items.push(DashItem::Header("Favorite sessions".into()));
            items.extend(favorites.into_iter().map(|s| DashItem::Session(Box::new(s))));
        }
        let recent = self.store.query(&Filter { limit: RECENT_SESSIONS, ..Default::default() }).unwrap_or_default();
        if !recent.is_empty() {
            items.push(DashItem::Header("Recent sessions".into()));
            items.extend(recent.into_iter().map(|s| DashItem::Session(Box::new(s))));
        }
        self.project_meta = crate::projects::ProjectStore::load(&crate::projects::ProjectStore::path_for(&self.paths));
        let projects = self.project_meta.merge(self.store.projects().unwrap_or_default());
        let shown: Vec<_> = projects.into_iter().take(self.cfg.projects.recent_limit.min(8)).collect();
        if !shown.is_empty() {
            items.push(DashItem::Header("Projects".into()));
            for p in shown {
                let label = format!(
                    "{}{} · {} sessions{}",
                    if p.favorite { "* " } else { "" },
                    crate::sanitize::one_line(p.display_name(), 30),
                    p.sessions,
                    if p.exists { "" } else { " · directory missing" }
                );
                items.push(DashItem::Project { dir: p.directory, label });
            }
        }
        self.dash_items = items;
        self.aux_sel = self.aux_sel.min(self.dash_selectable().len().saturating_sub(1));
    }

    pub(super) fn dashboard_key(&mut self, k: KeyEvent) -> bool {
        match k.code {
            KeyCode::Enter => {
                if let Some(item) = self.selected_dash().cloned() {
                    self.run_dash_item(item);
                }
                true
            }
            KeyCode::Char('r') => {
                self.reload_dashboard();
                true
            }
            _ => false,
        }
    }

    pub(super) fn run_dash_item(&mut self, item: DashItem) {
        match item {
            DashItem::Header(_) | DashItem::Info(_) => {}
            DashItem::ResumeLast { agent, .. } => match quick::last_session(&self.store, &self.adapters, agent) {
                // Ready and Blocked both go through the regular resume flow: a blocked session opens its explanation
                // (and, for resolvable issues, the Resolve dialog); no other session is ever chosen instead.
                Ok(LastSession::Ready(s)) => self.resume_session(*s),
                Ok(LastSession::Blocked { session, reason }) => {
                    self.error(format!("Not resumed automatically: {reason}. No other session was chosen."));
                    self.resume_session(*session);
                }
                Ok(LastSession::None) => self.info(format!("No {} sessions are indexed yet.", agent.label())),
                Err(e) => self.error(e.to_string()),
            },
            DashItem::NewSession(agent) => {
                let dir = self.cwd.to_string_lossy().into_owned();
                self.dialog = Some(Dialog::NewSession { agent, dir, profile: None });
            }
            DashItem::OpenHistory(Some(AgentId::CODEX)) => self.set_view(View::Codex),
            DashItem::OpenHistory(Some(AgentId::CLAUDE)) => self.set_view(View::Claude),
            // Agents without a dedicated history view are reached through the unified view.
            DashItem::OpenHistory(Some(_)) => self.set_view(View::Unified),
            DashItem::OpenHistory(None) => self.set_view(View::Unified),
            DashItem::Workspace { id, .. } => match self.workspaces.get(&id).cloned() {
                Some(ws) => {
                    self.launch_workspace_spec(&ws, false, false);
                }
                None => self.error("That workspace no longer exists."),
            },
            DashItem::Session(s) => self.resume_session(*s),
            DashItem::Project { dir, .. } => {
                self.set_view(View::Projects);
                let key = crate::projects::path_key(&dir);
                if let Some(i) = self.projects.iter().position(|p| crate::projects::path_key(&p.directory) == key) {
                    self.project_sel = i;
                    self.reload();
                }
            }
        }
    }

    /// One-line explanation of the selected dashboard row for the details area.
    pub fn dash_detail(&self) -> Vec<String> {
        match self.selected_dash() {
            Some(DashItem::ResumeLast { label, ready, .. }) => {
                vec![
                    label.clone(),
                    if *ready {
                        "Enter resumes it in a new terminal tab (same checks as the history view).".into()
                    } else {
                        "It is not resumed automatically; Enter opens the explanation or resolution dialog.".into()
                    },
                ]
            }
            Some(DashItem::Session(s)) => vec![
                crate::sanitize::one_line(s.display_title(), 120),
                format!(
                    "{} · {}",
                    s.agent.label(),
                    s.working_directory.as_ref().map(|d| d.display().to_string()).unwrap_or_else(|| "unknown directory".into())
                ),
            ],
            Some(DashItem::Project { dir, label }) => vec![label.clone(), dir.display().to_string()],
            Some(DashItem::Workspace { label, .. }) => vec![label.clone(), "Enter validates every slot and launches the workspace.".into()],
            Some(DashItem::NewSession(a)) => vec![format!("Start a new {} session; you choose the directory next.", a.label())],
            Some(DashItem::OpenHistory(_)) => vec!["Open the session history list.".into()],
            _ => Vec::new(),
        }
    }
}
