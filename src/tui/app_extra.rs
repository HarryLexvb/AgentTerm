//! Active-session, workspace and profile handling for the TUI (state transitions only; drawing is in `ui`).
use super::*;

/// Registry label of the transient (unsaved) workspace selection; it follows the arrangement chosen in the selection.
pub const PAIR_NAME: &str = "Split workspace";
use crate::agents::Capability;
use crate::profiles::{Compat, launch_compat};
use crate::registry::{LaunchState, Registry, fmt_age, now_secs};
use crate::workspaces::{Entry, SlotStatus, check_workspace};

const VERIFY_EVERY_SECS: u64 = 5;

impl App {
    // ---- Active / Workspaces lists ----

    pub fn aux_len(&self) -> usize {
        match self.view {
            View::Active => self.active.len(),
            View::Workspaces => self.workspaces.items.len(),
            View::Dashboard => self.dash_selectable().len(),
            View::Agents => self.agents.len(),
            _ => 0,
        }
    }

    pub fn reload_aux(&mut self) {
        if self.view == View::Dashboard {
            self.reload_dashboard();
            return;
        }
        if self.view == View::Agents {
            self.reload_agents();
            return;
        }
        if self.view == View::Active {
            self.active = match Registry::open(&self.paths).and_then(|r| r.evaluate(&*self.probe, now_secs())) {
                Ok(v) => v,
                Err(e) => {
                    self.error(format!("Active session registry unavailable: {e}"));
                    Vec::new()
                }
            };
            self.last_verify = Instant::now();
        }
        self.aux_sel = self.aux_sel.min(self.aux_len().saturating_sub(1));
    }

    /// Called from the event loop; re-verifies the Active list at a low rate while it is visible.
    pub fn tick(&mut self) {
        // A worker that ended without its final message (it panicked) must not leave the UI refusing launches forever.
        // The grace period covers the normal case where `Finished` is still in the channel.
        if let Some(l) = self.launch.as_mut()
            && l.job.is_finished()
        {
            match l.finished_seen {
                None => l.finished_seen = Some(Instant::now()),
                Some(t) if t.elapsed().as_secs() >= 2 => {
                    self.launch = None;
                    self.error("The launch worker stopped unexpectedly. Check the Active view for what started.");
                    self.dirty = true;
                }
                Some(_) => {}
            }
        }
        self.clean_tick();
        if self.view == View::Active && self.dialog.is_none() && self.last_verify.elapsed().as_secs() >= VERIFY_EVERY_SECS {
            self.reload_aux();
            self.dirty = true;
        }
    }

    pub fn selected_launch(&self) -> Option<&Launch> {
        (self.view == View::Active).then(|| self.active.get(self.aux_sel)).flatten()
    }

    pub fn selected_workspace(&self) -> Option<&Workspace> {
        (self.view == View::Workspaces).then(|| self.workspaces.items.get(self.aux_sel)).flatten()
    }

    /// Keys of the Active / Workspaces views. Returns true when consumed.
    pub(super) fn aux_key(&mut self, k: KeyEvent) -> bool {
        if self.view == View::Dashboard {
            return self.dashboard_key(k);
        }
        if self.view == View::Agents {
            return self.agents_key(k);
        }
        match (self.view, k.code) {
            (View::Active, KeyCode::Char('r')) => {
                self.reload_aux();
                self.info("Active sessions re-verified against running processes.");
            }
            (View::Active, KeyCode::Enter | KeyCode::Char('i')) => {
                if let Some(l) = self.selected_launch() {
                    let text = launch_summary(l, now_secs());
                    self.dialog = Some(Dialog::Info { title: "Launch details".into(), text });
                }
            }
            (View::Active, KeyCode::Char('x') | KeyCode::Delete) => {
                if let Some(l) = self.selected_launch().cloned() {
                    if matches!(l.state, LaunchState::Running | LaunchState::LauncherRunning | LaunchState::Starting) {
                        self.error(
                            "Only finished records can be forgotten. AgentTerm never stops agent processes; close the agent's own tab.",
                        );
                    } else {
                        self.dialog = Some(Dialog::Confirm {
                            text: "Forget this finished launch record? Only AgentTerm's record is removed; the agent's own session history is untouched.".into(),
                            action: ConfirmAction::ForgetLaunch(l.launch_id.clone()),
                        });
                    }
                }
            }
            (View::Workspaces, KeyCode::Enter) => self.launch_selected_workspace(),
            (View::Workspaces, KeyCode::Char('n')) => {
                let dir = self.cwd.to_string_lossy().into_owned();
                let entries = self.launchable_agents().into_iter().take(2).map(|a| Entry::new_session(a, &dir)).collect();
                let ws = Workspace::new("New workspace", entries);
                self.dialog = Some(Dialog::WsEdit { ws, is_new: true, row: 0, editing: false });
            }
            (View::Workspaces, KeyCode::Char('e')) => {
                if let Some(ws) = self.selected_workspace().cloned() {
                    self.dialog = Some(Dialog::WsEdit { ws, is_new: false, row: 0, editing: false });
                }
            }
            (View::Workspaces, KeyCode::Char('r')) => {
                if let Some(w) = self.selected_workspace() {
                    self.dialog = Some(Dialog::WsName { purpose: WsPurpose::Rename(w.id.clone()), text: w.name.clone() });
                }
            }
            (View::Workspaces, KeyCode::Char('d')) => {
                if let Some(w) = self.selected_workspace() {
                    self.dialog = Some(Dialog::WsName { purpose: WsPurpose::Duplicate(w.id.clone()), text: format!("{} (copy)", w.name) });
                }
            }
            (View::Workspaces, KeyCode::Char('x') | KeyCode::Delete) => {
                if let Some(w) = self.selected_workspace() {
                    self.dialog = Some(Dialog::Confirm {
                        text: format!(
                            "Delete saved workspace \"{}\"? Only this saved entry is removed; sessions and agent files stay untouched.",
                            crate::sanitize::one_line(&w.name, 60)
                        ),
                        action: ConfirmAction::DeleteWorkspace(w.id.clone()),
                    });
                }
            }
            _ => return false,
        }
        true
    }

    pub(super) fn confirmed(&mut self, action: ConfirmAction) {
        match action {
            ConfirmAction::ForgetLaunch(id) => match Registry::open(&self.paths).and_then(|r| r.delete(&id)) {
                Ok(_) => {
                    self.reload_aux();
                    self.info("Record forgotten (the agent's own session history is untouched).");
                }
                Err(e) => self.error(format!("Could not forget the record: {e}")),
            },
            ConfirmAction::DeleteWorkspace(id) => match self.workspaces.delete(&id) {
                Ok(()) => {
                    self.reload_aux();
                    self.info("Workspace deleted.");
                }
                Err(e) => self.error(format!("Could not delete workspace: {e}")),
            },
        }
    }

    // ---- guarded launching ----

    /// Launches `calls` unless a verified live launch of one of the same sessions exists (then a warning dialog is
    /// shown and false is returned). Returns true only when a launch was started.
    /// Agents a user may launch from ordinary selections: registered, enabled, able to start sessions.
    pub fn launchable_agents(&self) -> Vec<AgentId> {
        self.adapters
            .iter()
            .filter(|a| a.launch_enabled() && a.capabilities().contains(&Capability::NewSession))
            .map(|a| a.kind())
            .collect()
    }

    /// Why `s` cannot be staged or launched right now (agent disabled, cannot resume, archived, gone).
    pub(crate) fn session_problem(&self, s: &Session) -> Option<String> {
        let Some(adapter) = adapter_for(&self.adapters, s.agent) else {
            return Some(format!("{} is not available", s.agent.label()));
        };
        if !adapter.capabilities().contains(&Capability::ResumeSession) {
            return Some(format!("{} cannot resume sessions", s.agent.label()));
        }
        if !adapter.launch_enabled() {
            return Some(format!("{} is disabled in AgentTerm (Agents view: press e to enable it)", s.agent.label()));
        }
        match self.store.find(&s.internal_id) {
            Ok(Some(f)) if f.archived => Some("the session is archived".into()),
            Ok(Some(_)) => None,
            _ => Some("the session is no longer in the index".into()),
        }
    }

    /// `session_problem` without the index lookup, for code that runs on every frame (the toolbar). It uses the row's
    /// own data, so it never touches the database while rendering.
    pub(crate) fn session_problem_light(&self, s: &Session) -> Option<String> {
        let a = adapter_for(&self.adapters, s.agent)?;
        if !a.capabilities().contains(&Capability::ResumeSession) {
            return Some(format!("{} cannot resume sessions", s.agent.label()));
        }
        if !a.launch_enabled() {
            return Some(format!("{} is disabled in AgentTerm", s.agent.label()));
        }
        s.archived.then(|| "the session is archived".to_string())
    }

    /// Adds `s` to the selection. Refuses disabled agents, agents that cannot resume and duplicates.
    pub fn stage_session(&mut self, s: Session) -> bool {
        if let Some(why) = self.session_problem(&s) {
            self.error(format!("Cannot add this session: {why}."));
            return false;
        }
        if self.staged.iter().any(|x| x.session.as_ref().is_some_and(|o| o.internal_id == s.internal_id)) {
            self.info("That session is already in the workspace selection.");
            return false;
        }
        let fallback = self.cwd.to_string_lossy().into_owned();
        let entry = Entry::from_session(&s, &fallback);
        let label = s.agent.label();
        self.staged.push(Staged { entry, session: Some(s), problem: None });
        // Codex + Claude together follow the configured default order; any later reorder is the user's.
        if self.staged.len() == 2 {
            let claude_first = self.cfg.terminal.pane_order == "claude-first";
            let [a, b] = [self.staged[0].agent(), self.staged[1].agent()];
            let pair = (a == AgentId::CODEX && b == AgentId::CLAUDE) || (a == AgentId::CLAUDE && b == AgentId::CODEX);
            if pair && (a == AgentId::CLAUDE) != claude_first {
                self.staged.swap(0, 1);
            }
        }
        self.staged_sel = self.staged.len() - 1;
        let n = self.staged.len();
        self.info(format!("Added {label} session ({n} selected). + add more · L launch · W review · - clear"));
        true
    }

    /// Stages the selected session of the current list.
    pub(super) fn stage_selected(&mut self) {
        match self.selected().cloned() {
            Some(s) => {
                self.stage_session(s);
            }
            None => self.error("Select a session first, then press + to add it to the workspace selection."),
        }
    }

    /// Adds a new-session entry (first launchable agent, current project directory).
    pub(super) fn stage_new(&mut self) {
        let Some(agent) = self.launchable_agents().first().copied() else {
            self.error("No enabled agent can start a new session.");
            return;
        };
        let dir = self.selected().and_then(|s| s.working_directory.clone()).filter(|d| d.is_dir()).unwrap_or_else(|| self.cwd.clone());
        self.staged.push(Staged { entry: Entry::new_session(agent, &dir.to_string_lossy()), session: None, problem: None });
        self.staged_sel = self.staged.len() - 1;
        self.info("Added a new-session entry. g changes its agent.");
    }

    pub(super) fn clear_staged(&mut self) {
        self.staged.clear();
        self.staged_sel = 0;
        self.info("Workspace selection cleared.");
    }

    /// Whether `m` can open `n` staged sessions: within the verified pane count and, for splits of three or more, not in
    /// the host window unless the user opted in (`[terminal] host_splits`).
    pub fn mode_available(&self, m: PairMode, n: usize) -> bool {
        if !m.available(n) {
            return false;
        }
        let split = matches!(m, PairMode::Side | PairMode::Stacked);
        !(split && launch::split_problem(n, &launch::LaunchOptions::from_config(&self.cfg.terminal, Layout::Side)).is_some())
    }

    pub(super) fn set_pair_mode(&mut self, m: PairMode) {
        if m.available(self.staged.len()) && !self.mode_available(m, self.staged.len()) {
            let opts = launch::LaunchOptions::from_config(&self.cfg.terminal, Layout::Side);
            self.error(launch::split_problem(self.staged.len(), &opts).unwrap_or_default());
            return;
        }
        if !m.available(self.staged.len()) {
            self.error(format!(
                "{} panes in one tab are not supported yet (at most {}); choose Tabs.",
                self.staged.len(),
                launch::VERIFIED_PANES
            ));
            return;
        }
        self.pair_mode = m;
        self.info(format!("Workspace selection opens as: {} {}.", m.glyph(self.staged.len()), m.label()));
    }

    pub(super) fn unstage(&mut self, i: usize) {
        if i < self.staged.len() {
            let s = self.staged.remove(i);
            self.staged_sel = self.staged_sel.min(self.staged.len().saturating_sub(1));
            self.info(format!("Removed {} from the workspace selection.", s.agent().label()));
            if !self.mode_available(self.pair_mode, self.staged.len()) {
                self.pair_mode = PairMode::Tabs;
            }
        }
    }

    /// Moves entry `i` one place earlier (`up`) or later; the pane order follows the list order.
    pub(super) fn move_staged(&mut self, i: usize, up: bool) {
        let j = if up { i.checked_sub(1) } else { Some(i + 1).filter(|j| *j < self.staged.len()) };
        if let (true, Some(j)) = (i < self.staged.len(), j) {
            self.staged.swap(i, j);
            self.staged_sel = j;
        }
    }

    pub(super) fn open_staging(&mut self) {
        if self.staged.is_empty() {
            self.info("The workspace selection is empty. Select a session and press + to add it.");
        }
        self.staged_sel = self.staged_sel.min(self.staged.len().saturating_sub(1));
        self.dialog = Some(Dialog::Staging);
    }

    pub(super) fn dismiss_tip(&mut self) {
        self.tip_visible = false;
        let _ = std::fs::create_dir_all(&self.paths.data_dir);
        let _ = std::fs::write(self.paths.data_dir.join("tip.dismissed"), b"1");
    }

    /// Enter / double-click: the preferred opening behavior (`[ui] enter_opens`). `resume` opens a tab as always.
    pub(super) fn open_selected(&mut self) {
        let split = self.cfg.ui.enter_opens == "split" && !self.view.is_aux() && !(self.view == View::Projects && self.focus == 0);
        if split && self.selected().is_some() {
            self.stage_selected();
        } else {
            self.resume_selected();
        }
    }

    /// Re-checks every staged entry after a refresh. Entries stay (so selections survive live refresh and resizing);
    /// an entry that became unusable is flagged with the reason, never dropped silently.
    pub(super) fn validate_staged(&mut self) {
        for i in 0..self.staged.len() {
            let fresh = self.staged[i].session.as_ref().and_then(|s| self.store.find(&s.internal_id).ok().flatten());
            let problem = match (&self.staged[i].session, &fresh) {
                (Some(old), _) => self.session_problem(old),
                (None, _) => adapter_for(&self.adapters, self.staged[i].agent())
                    .filter(|a| a.launch_enabled() && a.capabilities().contains(&Capability::NewSession))
                    .is_none()
                    .then(|| format!("{} cannot start new sessions right now", self.staged[i].agent().label())),
            };
            if let Some(f) = fresh {
                self.staged[i].session = Some(f);
            }
            self.staged[i].problem = problem;
        }
    }

    fn staged_workspace(&self) -> Workspace {
        let mut w = Workspace::new(PAIR_NAME, self.staged.iter().map(|s| s.entry.clone()).collect());
        w.layout = self.pair_mode.layout();
        w
    }

    /// Launches exactly the staged entries, in order. Nothing unstaged is ever launched.
    pub(super) fn launch_staged(&mut self) {
        if self.staged.is_empty() {
            self.error("Nothing selected. Press + on a session to add it, then launch.");
            return;
        }
        self.validate_staged();
        if let Some(bad) = self.staged.iter().find(|s| s.problem.is_some()) {
            let msg = format!("{}: {}. Remove it (x) to continue.", bad.agent().label(), bad.problem.clone().unwrap_or_default());
            self.error(msg);
            self.dialog = Some(Dialog::Staging);
            return;
        }
        let ws = self.staged_workspace();
        // The selection is cleared when the launch finishes with something started, not when it is requested.
        if self.launch_workspace_spec(&ws, true, true) && !matches!(self.dialog, Some(Dialog::ActiveWarn { .. })) {
            self.dialog = None;
        }
    }

    /// Opens the name prompt to save the selection as a workspace.
    pub(super) fn save_staged_as_workspace(&mut self) {
        if self.staged.is_empty() {
            self.error("Nothing selected to save.");
            return;
        }
        let ws = self.staged_workspace();
        self.dialog = Some(Dialog::WsName { text: "My workspace".into(), purpose: WsPurpose::SaveNew(Box::new(ws)) });
    }

    pub(super) fn staging_key(&mut self, k: KeyEvent) -> bool {
        let n = self.staged.len();
        let sel = self.staged_sel.min(n.saturating_sub(1));
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => return false,
            KeyCode::Up if k.modifiers.contains(KeyModifiers::SHIFT) => self.move_staged(sel, true),
            KeyCode::Down if k.modifiers.contains(KeyModifiers::SHIFT) => self.move_staged(sel, false),
            KeyCode::Char('<') | KeyCode::Char('K') => self.move_staged(sel, true),
            KeyCode::Char('>') | KeyCode::Char('J') => self.move_staged(sel, false),
            KeyCode::Up => self.staged_sel = sel.saturating_sub(1),
            KeyCode::Down => self.staged_sel = (sel + 1).min(n.saturating_sub(1)),
            KeyCode::Char('x') | KeyCode::Delete => self.unstage(sel),
            KeyCode::Char('c') | KeyCode::Char('-') => self.clear_staged(),
            KeyCode::Char('V') | KeyCode::Char('v') => self.set_pair_mode(self.pair_mode.next_where(|m| self.mode_available(m, n))),
            KeyCode::Char('a') => self.stage_new(),
            KeyCode::Char('g') => {
                if let Some(st) = self.staged.get(sel).filter(|s| s.session.is_none()) {
                    let all = self.launchable_agents();
                    let next = all.iter().position(|a| *a == st.agent()).map(|i| all[(i + 1) % all.len()]).or_else(|| all.first().copied());
                    if let Some(a) = next {
                        self.staged[sel].entry.agent = a;
                    }
                } else {
                    self.error("Only a new-session entry can change agent (an existing session belongs to its agent).");
                }
            }
            KeyCode::Char('s') => {
                self.save_staged_as_workspace();
                return false;
            }
            KeyCode::Enter | KeyCode::Char('l') | KeyCode::Char('L') => {
                self.launch_staged();
                // Stay open while the selection still exists (a refused launch explains why in the status line).
                return matches!(self.dialog, Some(Dialog::Staging)) || (self.dialog.is_none() && !self.staged.is_empty());
            }
            _ => {}
        }
        true
    }

    pub(super) fn launch_guarded(&mut self, calls: Vec<AgentCall>, workspace: Option<(String, Layout)>, force: bool) -> bool {
        if self.launch.is_some() {
            self.error("A launch is already in progress. Wait for it to finish or press Esc to cancel it.");
            return false;
        }
        if !force {
            let now = now_secs();
            let mut lines = Vec::new();
            if let Ok(reg) = Registry::open(&self.paths) {
                for c in &calls {
                    let Some(id) = &c.session else { continue };
                    for l in reg.live_for_session(&*self.probe, c.agent, id, now).unwrap_or_default() {
                        lines.push(format!(
                            "{} session {} is already {} (launched {} ago, launch id {}).",
                            c.agent.label(),
                            crate::sanitize::one_line(id, 40),
                            l.state.label(),
                            fmt_age(now - l.launched_at),
                            l.launch_id
                        ));
                    }
                }
            }
            if !lines.is_empty() {
                self.dialog = Some(Dialog::ActiveWarn { calls, workspace, lines });
                return false;
            }
        }
        let (name, layout) = match &workspace {
            Some((n, l)) => (Some(n.as_str()), *l),
            None => (None, Layout::Side),
        };
        let mut opts = launch::LaunchOptions::from_config(&self.cfg.terminal, layout);
        if name == Some(PAIR_NAME) {
            // A transient pair follows the arrangement chosen in the strip, never the saved-workspace setting.
            let (arrangement, destination) = match self.pair_mode {
                PairMode::Tabs => (launch::Arrangement::Tabs, opts.destination),
                PairMode::Window => (launch::Arrangement::Panes, launch::Destination::Window),
                PairMode::Side | PairMode::Stacked => (launch::Arrangement::Panes, opts.destination),
            };
            opts.arrangement = arrangement;
            opts.destination = destination;
        }
        if opts.arrangement == launch::Arrangement::Panes && calls.len() > 1 {
            // The window size is only known for a tab in this window; a new window opens at the terminal's default size.
            let size = (opts.destination == launch::Destination::Tab).then(|| ratatui::crossterm::terminal::size().ok()).flatten();
            if let Some(why) = launch::pane_problem(calls.len(), opts.layout, size).or_else(|| launch::split_problem(calls.len(), &opts)) {
                let hint = if name == Some(PAIR_NAME) {
                    " Press V to change the arrangement."
                } else {
                    " Set [terminal] arrangement = \"tabs\" in Settings."
                };
                self.error(format!("{why}{hint}"));
                return false;
            }
        }
        let post = std::mem::take(&mut self.next_post);
        self.start_launch(calls, name.map(str::to_string), opts, post);
        true
    }

    /// Starts a launch on a worker thread. Only one runs at a time: a second request is refused with a reason, which
    /// also prevents a double press from launching the same sessions twice.
    fn start_launch(&mut self, calls: Vec<AgentCall>, workspace: Option<String>, opts: launch::LaunchOptions, post: PostLaunch) {
        self.launch_seq += 1;
        let id = self.launch_seq;
        let tx = self.tx.clone();
        let tags: Vec<String> = calls.iter().map(|c| c.agent.tag().trim().to_string()).collect();
        let (me, spawner) = match &self.spawn_override {
            Some((me, sp)) => (Some(me.clone()), Some(sp.clone())),
            None => (None, None),
        };
        let req = crate::launcher::LaunchRequest { calls, workspace, opts, me, spawner };
        let n = tags.len();
        let job = crate::launcher::Job::start(
            req,
            self.paths.clone(),
            Box::new(move |ev| {
                let _ = tx.send(Msg::Launch(id, ev));
            }),
        );
        self.launch = Some(LaunchView { id, job, tags, states: vec![EntryState::Pending; n], post, finished_seen: None });
        self.status_progress();
    }

    /// Requests cancellation of the running launch (no-op without one).
    pub(super) fn cancel_launch(&mut self) {
        match &self.launch {
            Some(l) if !l.job.is_cancelled() => {
                l.job.cancel();
                self.info("Cancelling: no further tabs or panes will be opened. Sessions that already started keep running.");
            }
            Some(_) => self.info("Already cancelling..."),
            None => {}
        }
    }

    /// One-line progress shown in the status area (the selection strip shows the same state with a Cancel control).
    fn status_progress(&mut self) {
        let Some(l) = &self.launch else { return };
        let msg = format!(
            "Launching {} entries: {} started, {} registered. Esc cancels (started sessions keep running).",
            l.states.len(),
            l.started(),
            l.registered()
        );
        self.info(msg);
    }

    pub(super) fn launch_event(&mut self, id: u64, ev: JobEvent) {
        if self.launch.as_ref().is_none_or(|l| l.id != id) {
            return; // a stale job
        }
        match ev {
            JobEvent::Entry { index, state } => {
                if let Some(l) = self.launch.as_mut()
                    && let Some(slot) = l.states.get_mut(index)
                {
                    *slot = state;
                }
                if self.launch.as_ref().is_some_and(|l| !l.job.is_cancelled()) {
                    self.status_progress();
                }
            }
            JobEvent::Finished(result) => {
                let Some(l) = self.launch.take() else { return };
                let post = l.post.clone();
                l.job.shutdown();
                match result {
                    Ok(report) => {
                        let clean = report.failed.is_empty() && !report.cancelled && !report.states.contains(&EntryState::TimedOut);
                        if clean {
                            let msg = if post.success.is_empty() { report.summary() } else { post.success.clone() };
                            match &post.warning {
                                Some(w) => self.error(format!("{msg} Warning: {w}")),
                                None => self.info(msg),
                            }
                        } else {
                            self.error(report.summary());
                        }
                        if post.clear_staged && clean {
                            self.staged.clear();
                            self.staged_sel = 0;
                        }
                    }
                    Err(e) => self.error(e),
                }
                if self.view == View::Active {
                    self.reload_aux();
                }
            }
        }
    }

    // ---- profiles ----

    pub(super) fn next_profile(&self, agent: AgentId, current: Option<&str>) -> Option<String> {
        let ids: Vec<&Profile> = self.profiles.iter().filter(|p| p.agent == agent && p.config_dir.is_some()).collect();
        let pos = current.and_then(|c| ids.iter().position(|p| p.id == c));
        match pos {
            None if current.is_none() => ids.first().map(|p| p.id.clone()),
            Some(i) => ids.get(i + 1).map(|p| p.id.clone()),
            None => None,
        }
    }

    pub fn profiles_for(&self, session: Option<&Session>) -> Vec<Profile> {
        self.profiles.iter().filter(|p| session.is_none_or(|s| p.agent == s.agent)).cloned().collect()
    }

    pub(super) fn open_profiles(&mut self) {
        let session = self.selected().cloned();
        self.dialog = Some(Dialog::Profiles { session, sel: 0 });
    }

    pub(super) fn profiles_key(&mut self, session: &Option<Session>, sel: &mut usize, k: KeyEvent) -> bool {
        let rows = self.profiles_for(session.as_ref());
        match k.code {
            KeyCode::Esc | KeyCode::Char('q' | 'p') => return false,
            KeyCode::Up => *sel = sel.saturating_sub(1),
            KeyCode::Down => *sel = (*sel + 1).min(rows.len().saturating_sub(1)),
            KeyCode::Home => *sel = 0,
            KeyCode::End => *sel = rows.len().saturating_sub(1),
            KeyCode::Enter => {
                let (Some(s), Some(p)) = (session, rows.get(*sel)) else { return true };
                match launch_compat(s.profile_id.as_deref(), p, &self.profiles) {
                    Compat::Block(why) => {
                        self.error(format!("Not launched: {why}."));
                        return true;
                    }
                    Compat::Ok | Compat::Warn(_) => {}
                }
                let issue = adapter_for(&self.adapters, s.agent).and_then(|a| a.resume_issue(s, &self.profiles));
                if let Some(
                    i @ (ResumeIssue::ArchivedSession
                    | ResumeIssue::UnknownDirectory
                    | ResumeIssue::MissingDirectory(_)
                    | ResumeIssue::ProfileMismatch { .. }),
                ) = issue
                {
                    self.error(format!("Not launched: {}. Use Enter on the session to resolve it first.", describe_issue(&i)));
                    return true;
                }
                let dir = s.working_directory.clone().unwrap_or_default();
                let profile = p.config_dir.is_some().then(|| p.id.clone());
                let s = s.clone();
                self.do_resume_with(&s, dir, profile, false);
                return false;
            }
            _ => {}
        }
        true
    }

    // ---- workspaces ----

    /// `S` in a session list: saves the selected session as a one-entry workspace to extend in the editor.
    pub(super) fn save_selection_as_workspace(&mut self) {
        let cwd = self.cwd.to_string_lossy().into_owned();
        let entries: Vec<Entry> = if self.staged.is_empty() {
            self.selected().map(|s| vec![Entry::from_session(s, &cwd)]).unwrap_or_default()
        } else {
            self.staged.iter().map(|s| s.entry.clone()).collect()
        };
        if entries.is_empty() {
            self.error("Select a session first; it becomes an entry of the new workspace.");
            return;
        }
        let ws = Workspace::new("Workspace", entries);
        self.dialog = Some(Dialog::WsName { text: "My workspace".into(), purpose: WsPurpose::SaveNew(Box::new(ws)) });
    }

    pub(super) fn ws_name_key(&mut self, purpose: &WsPurpose, text: &mut String, k: KeyEvent) -> bool {
        match k.code {
            KeyCode::Esc => return false,
            KeyCode::Enter => {
                let result = match purpose {
                    WsPurpose::SaveNew(ws) => {
                        let mut w = (**ws).clone();
                        w.name = crate::workspaces::clean_name(text);
                        self.workspaces.add(w).map(|_| "Workspace saved.")
                    }
                    WsPurpose::Rename(id) => self.workspaces.rename(id, text).map(|_| "Workspace renamed."),
                    WsPurpose::Duplicate(id) => self.workspaces.duplicate(id, text).map(|_| "Workspace duplicated."),
                };
                match result {
                    Ok(m) => {
                        self.reload_aux();
                        self.info(m);
                    }
                    Err(e) => self.error(format!("Could not save workspace: {e}")),
                }
                return false;
            }
            c => edit_text(text, c, k.modifiers),
        }
        true
    }

    /// Validation of every configured slot, shown in the edit dialog and used before launching.
    pub fn workspace_status(&self, ws: &Workspace) -> Vec<(AgentId, SlotStatus)> {
        check_workspace(ws, &self.store, &self.adapters, &self.profiles).into_iter().map(|(a, s, _)| (a, s)).collect()
    }

    pub(super) fn launch_selected_workspace(&mut self) {
        let Some(ws) = self.selected_workspace().cloned() else {
            self.error("No workspace selected. Press n to create one.");
            return;
        };
        self.launch_workspace_spec(&ws, false, false);
    }

    /// Validates then launches. Anything unresolved opens the editor with the reasons instead of launching.
    pub(super) fn launch_workspace_spec(&mut self, ws: &Workspace, from_editor: bool, clear_staged: bool) -> bool {
        let checked = check_workspace(ws, &self.store, &self.adapters, &self.profiles);
        if checked.is_empty() {
            self.error("This workspace has no entries; edit it and add one (a).");
            return false;
        }
        if let Some((a, st, _)) = checked.iter().find(|(_, s, _)| !s.is_ready()) {
            self.error(format!("{}: {}. Resolve it before launching.", a.label(), st.describe()));
            if !from_editor {
                self.dialog = Some(Dialog::WsEdit { ws: ws.clone(), is_new: false, row: 0, editing: false });
            }
            return false;
        }
        let calls: Vec<AgentCall> = checked.into_iter().filter_map(|(_, _, c)| c).collect();
        for c in &calls {
            if let Err(e) = launch::resolve_call(&self.adapters, c) {
                self.error(format!("{}: {e}", c.agent.label()));
                return false;
            }
        }
        let warnings = launch::workspace_warnings(&calls);
        self.next_post = PostLaunch {
            success: format!(
                "Workspace \"{}\" launched: {} session(s) (status: Starting).",
                crate::sanitize::one_line(&ws.name, 40),
                ws.entries.len()
            ),
            clear_staged,
            warning: (!warnings.is_empty()).then(|| warnings.join(" ")),
        };
        if !self.launch_guarded(calls, Some((ws.name.clone(), ws.layout)), false) {
            return matches!(self.dialog, Some(Dialog::ActiveWarn { .. }));
        }
        true
    }

    /// Editor rows: 0 name, 1 layout, 2.. one per entry, then "Add entry", then "Save".
    pub(super) fn ws_edit_key(&mut self, ws: &mut Workspace, is_new: bool, row: &mut usize, editing: &mut bool, k: KeyEvent) -> bool {
        let n = ws.entries.len();
        let total = n + 4;
        let entry = (*row >= 2 && *row < 2 + n).then(|| *row - 2);
        if *editing {
            match k.code {
                KeyCode::Esc | KeyCode::Enter => *editing = false,
                c => match (*row, entry) {
                    (0, _) => edit_text(&mut ws.name, c, k.modifiers),
                    (_, Some(i)) => edit_text(&mut ws.entries[i].dir, c, k.modifiers),
                    _ => {}
                },
            }
            return true;
        }
        match k.code {
            KeyCode::Esc => return false,
            KeyCode::Up | KeyCode::BackTab => *row = (*row + total - 1) % total,
            KeyCode::Down | KeyCode::Tab => *row = (*row + 1) % total,
            KeyCode::Char(' ') if *row == 1 => ws.layout = ws.layout.toggle(),
            KeyCode::Char('a') => self.ws_add_entry(ws, row),
            KeyCode::Char('x') | KeyCode::Delete => {
                if let Some(i) = entry {
                    ws.entries.remove(i);
                    *row = (*row).min(1 + ws.entries.len()).max(1);
                }
            }
            KeyCode::Char('<') | KeyCode::Char('K') => {
                if let Some(i) = entry.filter(|i| *i > 0) {
                    ws.entries.swap(i, i - 1);
                    *row -= 1;
                }
            }
            KeyCode::Char('>') | KeyCode::Char('J') => {
                if let Some(i) = entry.filter(|i| i + 1 < n) {
                    ws.entries.swap(i, i + 1);
                    *row += 1;
                }
            }
            KeyCode::Char('g') => {
                if let Some(i) = entry {
                    let all = self.launchable_agents();
                    let cur = ws.entries[i].agent;
                    if let Some(next) =
                        all.iter().position(|a| *a == cur).map(|p| all[(p + 1) % all.len()]).or_else(|| all.first().copied())
                    {
                        let e = &mut ws.entries[i];
                        *e = Entry { agent: next, session: None, dir: e.dir.clone(), profile: None, provider: None, model: None };
                    }
                }
            }
            KeyCode::Char('n') => {
                if let Some(i) = entry {
                    let e = &mut ws.entries[i];
                    e.session = None;
                    e.provider = None;
                    e.model = None;
                }
            }
            KeyCode::Char('p') => {
                if let Some(i) = entry {
                    let next = self.next_profile(ws.entries[i].agent, ws.entries[i].profile.as_deref());
                    ws.entries[i].profile = next;
                }
            }
            KeyCode::Char('l') => {
                let snapshot = ws.clone();
                if self.launch_workspace_spec(&snapshot, true, false) {
                    return !matches!(self.dialog, Some(Dialog::ActiveWarn { .. }));
                }
            }
            KeyCode::Char('b') => match entry {
                Some(i) => {
                    let (start, agent) = (ws.entries[i].dir.clone(), ws.entries[i].agent);
                    let snapshot = ws.clone();
                    self.open_browser(BrowseTarget::WorkspaceSlot { ws: Box::new(snapshot), is_new, row: *row, agent }, &start);
                    return false;
                }
                None => self.error("Move to an entry first."),
            },
            KeyCode::Char('d') => match entry {
                Some(_) => *editing = true,
                None => self.error("Move to an entry first."),
            },
            KeyCode::Char('L') => {
                let snapshot = ws.clone();
                if self.save_workspace_edit(&snapshot, is_new) {
                    // The workspace is saved now; the editor closes either way (a failed launch reports its reason).
                    self.launch_workspace_spec(&snapshot, true, false);
                    return false;
                }
            }
            KeyCode::Enter => match (*row, entry) {
                (0, _) => *editing = true,
                (1, _) => ws.layout = ws.layout.toggle(),
                (_, Some(i)) => {
                    let (agent, snapshot) = (ws.entries[i].agent, ws.clone());
                    self.open_pick(&snapshot, is_new, *row, agent);
                    return false;
                }
                _ if *row == 2 + n => self.ws_add_entry(ws, row),
                _ => return !self.save_workspace_edit(ws, is_new),
            },
            KeyCode::Char('s') => return !self.save_workspace_edit(ws, is_new),
            _ => {}
        }
        true
    }

    /// Appends a new-session entry for the first launchable agent and moves the cursor to it.
    fn ws_add_entry(&mut self, ws: &mut Workspace, row: &mut usize) {
        if ws.entries.len() >= crate::workspaces::MAX_ENTRIES {
            self.error(format!("A workspace holds at most {} entries.", crate::workspaces::MAX_ENTRIES));
            return;
        }
        let Some(agent) = self.launchable_agents().first().copied() else {
            self.error("No enabled agent can start a new session.");
            return;
        };
        let dir = ws.entries.last().map(|e| e.dir.clone()).unwrap_or_else(|| self.cwd.to_string_lossy().into_owned());
        ws.entries.push(Entry::new_session(agent, &dir));
        *row = 1 + ws.entries.len();
    }

    // ---- workspace session picker ----

    fn open_pick(&mut self, ws: &Workspace, is_new: bool, row: usize, agent: AgentId) {
        let dir_scope =
            ws.entries.get(row.wrapping_sub(2)).is_some_and(|s| !s.dir.trim().is_empty() && PathBuf::from(s.dir.trim()).is_dir());
        let mut p = WsPick {
            ws: ws.clone(),
            is_new,
            row,
            agent,
            query: String::new(),
            project_only: false,
            rows: Vec::new(),
            issues: Vec::new(),
            sel: 0,
            preview: Vec::new(),
        };
        // Start scoped to the slot's directory when it already has sessions, otherwise show everything.
        if dir_scope {
            p.project_only = true;
            self.pick_reload(&mut p);
            if p.rows.is_empty() {
                p.project_only = false;
            }
        }
        self.pick_reload(&mut p);
        self.dialog = Some(Dialog::WsPick(Box::new(p)));
        self.pick_preview();
    }

    fn pick_reload(&self, p: &mut WsPick) {
        let project = p.project_only.then(|| p.ws.entries.get(p.row.wrapping_sub(2)).map(|s| PathBuf::from(s.dir.trim()))).flatten();
        let filter = Filter { agent: Some(p.agent), project, text: p.query.clone(), limit: 200, ..Default::default() };
        p.rows = self.store.query(&filter).unwrap_or_default();
        p.issues = p
            .rows
            .iter()
            .map(|s| adapter_for(&self.adapters, s.agent).and_then(|a| a.resume_issue(s, &self.profiles)).map(|i| describe_issue(&i)))
            .collect();
        p.sel = p.sel.min(p.rows.len().saturating_sub(1));
        p.preview.clear();
    }

    /// Loads the conversation tail of the picker's selected session (file read; only on selection change).
    pub(super) fn pick_preview(&mut self) {
        let Some(Dialog::WsPick(p)) = &self.dialog else { return };
        let Some(s) = p.rows.get(p.sel).cloned() else { return };
        let msgs = adapter_for(&self.adapters, s.agent).and_then(|a| a.read_conversation(&s, 3).ok()).unwrap_or_default();
        if let Some(Dialog::WsPick(p)) = &mut self.dialog {
            p.preview = msgs;
        }
    }

    pub(super) fn ws_pick_key(&mut self, p: &mut WsPick, k: KeyEvent) -> bool {
        let before = p.sel;
        match k.code {
            KeyCode::Esc => {
                self.dialog = Some(Dialog::WsEdit { ws: p.ws.clone(), is_new: p.is_new, row: p.row, editing: false });
                return false;
            }
            KeyCode::Up => p.sel = p.sel.saturating_sub(1),
            KeyCode::Down => p.sel = (p.sel + 1).min(p.rows.len().saturating_sub(1)),
            KeyCode::PageUp => p.sel = p.sel.saturating_sub(10),
            KeyCode::PageDown => p.sel = (p.sel + 10).min(p.rows.len().saturating_sub(1)),
            KeyCode::Home => p.sel = 0,
            KeyCode::End => p.sel = p.rows.len().saturating_sub(1),
            KeyCode::Tab => {
                p.project_only = !p.project_only;
                self.pick_reload(p);
            }
            KeyCode::Enter => {
                let Some(s) = p.rows.get(p.sel).cloned() else {
                    self.error("No session to select; change the search or press Tab to widen the scope.");
                    return true;
                };
                if let Some(why) = p.issues.get(p.sel).cloned().flatten() {
                    let hard = matches!(
                        adapter_for(&self.adapters, s.agent).and_then(|a| a.resume_issue(&s, &self.profiles)),
                        Some(ResumeIssue::ArchivedSession | ResumeIssue::ProfileMismatch { .. } | ResumeIssue::UnknownOwnership { .. })
                    );
                    if hard {
                        self.error(format!("Cannot use this session: {why}."));
                        return true;
                    }
                }
                let identity = (s.agent, s.native_id.as_str());
                let taken = p.ws.entries.iter().enumerate().any(|(i, e)| i + 2 != p.row && e.identity() == Some(identity));
                if taken {
                    self.error("That session is already in this workspace.");
                    return true;
                }
                let fallback = self.cwd.to_string_lossy().into_owned();
                if let Some(slot) = p.ws.entries.get_mut(p.row.wrapping_sub(2)) {
                    let current = Some(slot.dir.clone()).filter(|d| !d.trim().is_empty()).unwrap_or(fallback);
                    let dir = s.working_directory.clone().filter(|d| d.is_dir()).map(|d| d.to_string_lossy().into_owned());
                    *slot = Entry {
                        agent: s.agent,
                        session: Some(s.native_id.clone()),
                        dir: dir.unwrap_or(current),
                        profile: None,
                        provider: s.provider.clone(),
                        model: s.model.clone(),
                    };
                }
                self.dialog = Some(Dialog::WsEdit { ws: p.ws.clone(), is_new: p.is_new, row: p.row, editing: false });
                return false;
            }
            KeyCode::Backspace => {
                p.query.pop();
                p.sel = 0;
                self.pick_reload(p);
            }
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                p.query.clear();
                p.sel = 0;
                self.pick_reload(p);
            }
            KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) && !c.is_control() && p.query.chars().count() < 200 => {
                p.query.push(c);
                p.sel = 0;
                self.pick_reload(p);
            }
            _ => {}
        }
        if p.sel != before {
            // The dialog is checked out while handling keys, so load the preview directly.
            let s = p.rows.get(p.sel).cloned();
            p.preview =
                s.and_then(|s| adapter_for(&self.adapters, s.agent).and_then(|a| a.read_conversation(&s, 3).ok())).unwrap_or_default();
        } else if p.preview.is_empty() {
            let s = p.rows.get(p.sel).cloned();
            p.preview =
                s.and_then(|s| adapter_for(&self.adapters, s.agent).and_then(|a| a.read_conversation(&s, 3).ok())).unwrap_or_default();
        }
        true
    }

    fn save_workspace_edit(&mut self, ws: &Workspace, is_new: bool) -> bool {
        if ws.entries.is_empty() {
            self.error("Add at least one entry (a).");
            return false;
        }
        if ws.has_duplicate_session() {
            self.error("Two entries resume the same session; remove one.");
            return false;
        }
        let mut w = ws.clone();
        w.name = crate::workspaces::clean_name(&w.name);
        let r = if is_new { self.workspaces.add(w).map(|_| ()) } else { self.workspaces.update(w) };
        match r {
            Ok(()) => {
                self.reload_aux();
                self.info("Workspace saved.");
                true
            }
            Err(e) => {
                self.error(format!("Could not save workspace: {e}"));
                false
            }
        }
    }
}

/// Multi-line, plain-text description of a launch record for the details dialog.
pub fn launch_summary(l: &Launch, now: i64) -> String {
    let none = "-";
    format!(
        "{} {} · {}\nDirectory: {}\nSession: {}\nProfile: {}\nLaunched {} ago · launch id {}\nLauncher PID {} · terminal wrapper PID {} · agent process PID {} (a .cmd/.ps1 install shows the shim)\nLast verified: {}\nPress Esc to close. AgentTerm never stops agent processes.",
        l.state.label(),
        l.agent.label(),
        l.workspace.as_deref().map(|w| format!("workspace {}", crate::sanitize::one_line(w, 40))).unwrap_or_else(|| "single launch".into()),
        crate::sanitize::one_line(&l.dir, 200),
        l.native_id.as_deref().unwrap_or("new session (id not known at launch)"),
        l.profile.as_deref().unwrap_or("default"),
        fmt_age(now - l.launched_at),
        l.launch_id,
        l.launcher_pid,
        l.wrapper_pid.map(|p| p.to_string()).unwrap_or_else(|| none.into()),
        match (l.shim, l.shim_pid, l.agent_pid) {
            (true, _, Some(p)) => format!(
                "shim PID {p} (a .cmd/.ps1 launcher; the agent process behind it was not identified, so this is shown as Launcher running)"
            ),
            (false, Some(sp), Some(p)) => format!("shim PID {sp} -> agent process PID {p} (resolved below the shim)"),
            (_, _, Some(p)) => format!("agent process PID {p}"),
            _ => "agent process PID -".to_string(),
        },
        l.verified_at.map(|t| format!("{} ago", fmt_age(now - t))).unwrap_or_else(|| "never".into()),
    )
}

// ---- history deletion (plan -> preview -> confirm -> execute -> reconcile) ----

impl App {
    pub(super) fn toggle_mark(&mut self) {
        let Some(s) = self.selected().cloned() else {
            self.error("Select a conversation first; m marks it for a bulk action.");
            return;
        };
        match self.marked.iter().position(|m| *m == s.internal_id) {
            Some(i) => {
                self.marked.remove(i);
            }
            None => self.marked.push(s.internal_id.clone()),
        }
        self.info(format!("{} conversation(s) marked. D deletes them (with a preview first); m toggles.", self.marked.len()));
    }

    /// D / Delete: plan deletion of the marked conversations, the selected one, or (Projects list) the whole project.
    pub(super) fn open_delete(&mut self) {
        if self.clean.is_some() {
            self.error("A history cleanup is already running (Esc cancels it).");
            return;
        }
        let hidden = self.hidden_marked();
        if hidden > 0 && self.view != View::Projects {
            self.info(format!("{hidden} selected conversation(s) are hidden by the current search or view; the preview lists everything that would be deleted."));
        }
        let scope = if self.view == View::Projects && self.focus == 0 {
            match self.projects.get(self.project_sel) {
                Some(p) => crate::deletion::Scope::Project(p.directory.clone()),
                None => return,
            }
        } else if !self.marked.is_empty() {
            crate::deletion::Scope::Sessions(self.marked.clone())
        } else if let Some(s) = self.selected() {
            crate::deletion::Scope::Sessions(vec![s.internal_id.clone()])
        } else {
            self.error("Select a conversation (or mark several with m) before deleting.");
            return;
        };
        self.start_delete(scope);
    }

    pub(super) fn start_delete(&mut self, scope: crate::deletion::Scope) {
        self.plan_delete(scope, crate::deletion::Mode::Quarantine, crate::deletion::Options::default(), false);
    }

    fn plan_delete(
        &mut self,
        scope: crate::deletion::Scope,
        mode: crate::deletion::Mode,
        options: crate::deletion::Options,
        agents_closed: bool,
    ) {
        // Bulk scopes (a project, an agent, everything) are checked on the worker; small explicit selections inline.
        if !matches!(&scope, crate::deletion::Scope::Sessions(v) if v.len() <= super::clean::INLINE_MAX) {
            self.plan_async(scope, mode, options, agents_closed);
            return;
        }
        let reg = Registry::open(&self.paths).ok();
        let lister = crate::procscan::SystemLister;
        let guards = crate::deletion::Guards { registry: reg.as_ref(), probe: &*self.probe, lister: &lister, agents_closed };
        let plan = crate::deletion::build_plan_with(&self.store, &self.adapters, &guards, scope, mode, options, now_secs());
        match plan {
            Ok(p) if p.items.is_empty() => self.error("Nothing to delete: no matching conversations are indexed."),
            Ok(p) => self.dialog = Some(Dialog::Delete { plan: Box::new(p), typed: String::new() }),
            Err(e) => self.error(format!("Could not prepare the deletion: {e}")),
        }
    }

    pub(super) fn delete_key(&mut self, plan: &mut Box<crate::deletion::Plan>, typed: &mut String, k: KeyEvent) -> bool {
        use crate::deletion::Mode;
        let can = plan.deletable_count() > 0;
        let bulk = plan.requires_typed_confirmation();
        match k.code {
            KeyCode::Esc => return false,
            // Confirms that every affected agent is closed (needed when AgentTerm cannot verify it); replans.
            // Only before typing starts: `A` is also a letter of the phrase DELETE ALL.
            KeyCode::Char('a') | KeyCode::Char('A') if typed.is_empty() => {
                let (scope, mode, closed) = (plan.scope.clone(), plan.mode, !plan.agents_closed);
                let options = plan.options;
                self.plan_delete(scope, mode, options, closed);
                return self.dialog.is_some();
            }
            KeyCode::Tab if can => {
                plan.mode = if plan.mode == Mode::Quarantine { Mode::Permanent } else { Mode::Quarantine };
            }
            // Enter never deletes a single conversation by itself: confirmation is an explicit `y`.
            KeyCode::Char('y') | KeyCode::Char('Y') if can && !bulk => return !self.run_delete(plan),
            KeyCode::Enter if can && bulk && typed.as_str() == plan.confirmation_phrase() => return !self.run_delete(plan),
            KeyCode::Backspace if bulk => {
                typed.pop();
            }
            KeyCode::Char(c) if bulk && typed.chars().count() < 24 => typed.push(c),
            _ => {}
        }
        true
    }

    /// Execute + Reconcile. Returns true when the dialog should close.
    fn run_delete(&mut self, plan: &crate::deletion::Plan) -> bool {
        if self.clean.is_some() {
            self.error("A history cleanup is already running (Esc cancels it).");
            return true;
        }
        if !matches!(&plan.scope, crate::deletion::Scope::Sessions(v) if v.len() <= super::clean::INLINE_MAX) {
            self.execute_async(plan.clone());
            return true;
        }
        let reg = Registry::open(&self.paths).ok();
        let lister = crate::procscan::SystemLister;
        let guards =
            crate::deletion::Guards { registry: reg.as_ref(), probe: &*self.probe, lister: &lister, agents_closed: plan.agents_closed };
        let out = crate::deletion::execute(plan, &mut self.store, &self.adapters, &guards, &self.paths, now_secs());
        self.marked.retain(|m| !out.deleted.contains(m));
        self.reload();
        let msg = out.summary();
        if out.failed.is_empty() && out.skipped.is_empty() {
            self.info(msg);
        } else {
            let first = out.failed.iter().chain(out.skipped.iter()).map(|(_, why)| why.as_str()).next().unwrap_or("");
            self.error(format!("{msg} First problem: {first}"));
        }
        true
    }
}
