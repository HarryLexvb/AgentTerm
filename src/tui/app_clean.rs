//! Multi-selection, context-menu dispatch and the history-cleanup flow for the TUI (state transitions only; drawing is
//! in `ui` and `menu`). Selection is keyed by the stable internal session id (`App.marked`), never by row index, so it
//! survives sorting, filtering and live updates. Every deletion still goes through `deletion` (plan -> preview ->
//! typed confirmation -> execute -> reconcile); this module only schedules it on the cleanup worker.
use super::*;
use crate::agents::Capability;
use crate::cleanup::{self, Event as CleanEvent, Request};
use crate::deletion::{Mode, Options, Outcome, Plan, Scope};

/// Explicit selections up to this size are planned and executed inline (bounded, instant); anything larger runs on the
/// cleanup worker so the interface never blocks on thousands of files.
pub const INLINE_MAX: usize = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CleanTarget {
    /// Every registered agent that has indexed sessions (agents without deletion support are reported and skipped).
    All,
    Agent(AgentId),
    Project(PathBuf),
}

#[derive(Clone, Debug)]
pub struct CleanRow {
    pub agent: AgentId,
    pub label: String,
    pub indexed: usize,
    pub supported: bool,
}

/// Options of the cleanup dialog (stage 1). Review (stage 2) is the regular delete dialog with the validated plan.
#[derive(Clone, Debug)]
pub struct CleanupDlg {
    pub target: CleanTarget,
    pub rows: Vec<CleanRow>,
    pub keep_favorites: bool,
    pub complete: bool,
    /// Keep a recoverable copy in AgentTerm's trash (quarantine) instead of removing the files outright.
    pub backup: bool,
    /// 0 keep favorites, 1 complete cleanup, 2 recoverable copy, 3 preview.
    pub sel: usize,
}

/// The cleanup step in progress (planning or executing); at most one, so cleanups never race each other.
pub struct CleanView {
    pub id: u64,
    pub job: cleanup::Job,
    pub done: usize,
    pub total: usize,
    pub finished_seen: Option<Instant>,
}

impl App {
    // ---- selection ----

    fn row_id(&self, pane: usize, index: usize) -> Option<String> {
        self.panes.get(pane).and_then(|p| p.rows.get(index)).map(|s| s.internal_id.clone())
    }

    /// Marked conversations that are not in the lists on screen (hidden by a search, filter or view change).
    pub fn hidden_marked(&self) -> usize {
        self.marked.iter().filter(|id| !self.panes.iter().any(|p| p.rows.iter().any(|s| &s.internal_id == *id))).count()
    }

    pub(super) fn clear_selection(&mut self) {
        let n = self.marked.len();
        self.marked.clear();
        self.anchor = None;
        self.info(if n == 0 { "Nothing was selected." } else { "Selection cleared." });
    }

    /// Ctrl+A / [Select]: marks the visible rows whose agent can delete its history.
    pub(super) fn select_all(&mut self) {
        let idx = if self.view == View::Projects { 1 } else { self.focus };
        let Some(pane) = self.panes.get(idx) else { return };
        let (mut added, mut skipped) = (0, 0);
        let ids: Vec<(String, AgentId)> = pane.rows.iter().map(|s| (s.internal_id.clone(), s.agent)).collect();
        for (id, agent) in ids {
            let can = adapter_for(&self.adapters, agent).is_some_and(|a| a.capabilities().contains(&Capability::DeleteSession));
            if !can {
                skipped += 1;
            } else if !self.marked.contains(&id) {
                self.marked.push(id);
                added += 1;
            }
        }
        let note = if skipped > 0 { format!(" ({skipped} skipped: their agent cannot delete history)") } else { String::new() };
        self.info(format!("{} selected{note}. D deletes them after a preview · Esc or [Clear] unselects.", self.marked.len()));
        let _ = added;
    }

    /// Mouse click on a list row with its modifiers: Ctrl toggles, Shift marks the range from the anchor.
    pub(super) fn click_row(&mut self, pane: usize, index: usize, mods: KeyModifiers) {
        let Some(id) = self.row_id(pane, index) else { return };
        self.focus = if self.view == View::Projects { 1 } else { pane };
        if let Some(p) = self.panes.get_mut(pane) {
            p.sel = index.min(p.rows.len().saturating_sub(1));
        }
        if mods.contains(KeyModifiers::SHIFT) {
            let from = self.anchor.as_ref().and_then(|a| self.panes[pane].rows.iter().position(|s| &s.internal_id == a)).unwrap_or(index);
            let (lo, hi) = (from.min(index), from.max(index));
            let ids: Vec<String> = self.panes[pane].rows[lo..=hi].iter().map(|s| s.internal_id.clone()).collect();
            for i in ids {
                if !self.marked.contains(&i) {
                    self.marked.push(i);
                }
            }
            self.info(format!("{} selected (range). D deletes them after a preview.", self.marked.len()));
        } else if mods.contains(KeyModifiers::CONTROL) {
            match self.marked.iter().position(|m| *m == id) {
                Some(i) => {
                    self.marked.remove(i);
                }
                None => self.marked.push(id.clone()),
            }
            self.anchor = Some(id);
            self.info(format!("{} selected. Ctrl+click toggles · Shift+click selects a range.", self.marked.len()));
        } else {
            self.anchor = Some(id);
        }
    }

    /// Drops marks whose conversation left the index (deleted elsewhere or by a refresh).
    pub(super) fn prune_marks(&mut self) {
        if !self.marked.is_empty() {
            let store = &self.store;
            self.marked.retain(|id| store.has_session(id).unwrap_or(true));
        }
    }

    /// Context-menu "Copy session ID": an OSC 52 sequence to the terminal's clipboard; the id is also shown so a
    /// terminal that blocks OSC 52 still lets the user read it.
    pub(super) fn copy_id(&mut self) {
        let Some(s) = self.selected().cloned() else { return };
        self.pending_osc = Some(format!("\x1b]52;c;{}\x07", super::super::menu::base64(s.native_id.as_bytes())));
        self.info(format!("Sent the session ID to the terminal clipboard (needs OSC 52 support): {}", s.native_id));
    }

    // ---- context menu ----

    pub(super) fn menu_key(&mut self, k: KeyEvent) {
        let Some(m) = self.menu.as_mut() else { return };
        match k.code {
            KeyCode::Esc => self.menu = None,
            KeyCode::Up => m.step(-1),
            KeyCode::Down => m.step(1),
            KeyCode::Home => {
                m.sel = m.items.iter().position(|i| i.disabled.is_none()).unwrap_or(0);
            }
            KeyCode::End => {
                m.sel = m.items.iter().rposition(|i| i.disabled.is_none()).unwrap_or(0);
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                let i = m.sel;
                self.activate_menu_item(i);
            }
            _ => {}
        }
    }

    /// Mouse press while a menu is open. Returns true when the event was consumed.
    pub(super) fn menu_mouse(&mut self, m: MouseEvent) -> bool {
        let Some(menu) = self.menu.as_ref() else { return false };
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                match menu.item_at(m.column, m.row) {
                    Some(i) => self.activate_menu_item(i),
                    None if menu.contains(m.column, m.row) => {}
                    None => self.menu = None,
                }
                true
            }
            MouseEventKind::Down(MouseButton::Right) => {
                // A right-click elsewhere closes this menu and opens the one for the new target.
                self.menu = None;
                self.open_context_menu(m.column, m.row);
                true
            }
            MouseEventKind::Down(_) | MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                if matches!(m.kind, MouseEventKind::Down(_)) {
                    self.menu = None;
                }
                true
            }
            _ => true,
        }
    }

    fn activate_menu_item(&mut self, i: usize) {
        let Some(item) = self.menu.as_ref().and_then(|m| m.items.get(i)).cloned() else { return };
        if let Some(why) = item.disabled {
            // Stay open: the explanation is shown and another entry can be chosen.
            self.error(format!("{}: {why}.", item.label.trim_end_matches('…')));
            return;
        }
        self.menu = None;
        self.perform(item.action);
    }

    // ---- cleanup dialog ----

    fn clean_rows(&self, target: &CleanTarget) -> Vec<CleanRow> {
        let row = |a: &dyn crate::agents::AgentAdapter, n: usize| CleanRow {
            agent: a.kind(),
            label: a.display_name().to_string(),
            indexed: n,
            supported: a.capabilities().contains(&Capability::DeleteSession),
        };
        match target {
            CleanTarget::All => {
                self.adapters.iter().map(|a| row(a.as_ref(), self.store.count_for(a.kind()))).filter(|r| r.indexed > 0).collect()
            }
            CleanTarget::Agent(id) => adapter_for(&self.adapters, *id).map(|a| vec![row(a, self.store.count_for(*id))]).unwrap_or_default(),
            CleanTarget::Project(dir) => {
                let all =
                    self.store.query(&Filter { project: Some(dir.clone()), limit: 1_000_000, ..Default::default() }).unwrap_or_default();
                self.adapters
                    .iter()
                    .filter_map(|a| {
                        let n = all.iter().filter(|s| s.agent == a.kind()).count();
                        (n > 0).then(|| row(a.as_ref(), n))
                    })
                    .collect()
            }
        }
    }

    pub(super) fn open_cleanup(&mut self, target: CleanTarget) {
        if self.clean.is_some() {
            self.error("A history cleanup is already running (Esc cancels it).");
            return;
        }
        let rows = self.clean_rows(&target);
        if rows.is_empty() {
            self.error("Nothing to clean: no conversations are indexed for this target.");
            return;
        }
        self.dialog =
            Some(Dialog::Cleanup(Box::new(CleanupDlg { target, rows, keep_favorites: true, complete: false, backup: true, sel: 3 })));
    }

    /// "Delete <agent> history…": the agent of the selected session (or of the selected agent row).
    pub(super) fn cleanup_agent(&mut self) {
        let agent = self.selected().map(|s| s.agent).or_else(|| self.selected_agent().map(|r| r.id));
        match agent {
            Some(a) => self.open_cleanup(CleanTarget::Agent(a)),
            None => self.error("Select a conversation or an agent first."),
        }
    }

    /// "Delete project history…": the project of the selected session or the focused project row.
    pub(super) fn cleanup_project(&mut self) {
        let dir = self.selected().and_then(|s| s.working_directory.clone()).or_else(|| self.focused_project_dir());
        match dir {
            Some(d) => self.open_cleanup(CleanTarget::Project(d)),
            None => self.error("The project folder of this conversation is unknown."),
        }
    }

    pub(super) fn cleanup_key(&mut self, d: &mut Box<CleanupDlg>, k: KeyEvent) -> bool {
        match k.code {
            KeyCode::Esc => return false,
            KeyCode::Up => d.sel = d.sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Tab => d.sel = (d.sel + 1).min(3),
            KeyCode::Char('f') => self.cleanup_toggle(d, 0),
            KeyCode::Char('c') => self.cleanup_toggle(d, 1),
            KeyCode::Char('b') => self.cleanup_toggle(d, 2),
            KeyCode::Char('p') => return self.cleanup_preview(d),
            KeyCode::Enter | KeyCode::Char(' ') => {
                let i = d.sel;
                return self.cleanup_activate(d, i);
            }
            _ => {}
        }
        true
    }

    fn cleanup_toggle(&mut self, d: &mut CleanupDlg, i: usize) {
        match i {
            0 => {
                d.keep_favorites = !d.keep_favorites;
                if d.keep_favorites {
                    d.complete = false;
                }
            }
            1 => {
                d.complete = !d.complete;
                if d.complete {
                    d.keep_favorites = false;
                }
            }
            _ => d.backup = !d.backup,
        }
    }

    /// Shared by Enter and mouse clicks: toggle rows 0-2, preview on row 3. Returns whether the dialog stays open.
    pub(super) fn cleanup_activate(&mut self, d: &mut Box<CleanupDlg>, i: usize) -> bool {
        d.sel = i.min(3);
        if i >= 3 {
            return self.cleanup_preview(d);
        }
        self.cleanup_toggle(d, i);
        true
    }

    fn cleanup_preview(&mut self, d: &CleanupDlg) -> bool {
        let scope = match &d.target {
            CleanTarget::All => Scope::AllOf(d.rows.iter().map(|r| r.agent).collect()),
            CleanTarget::Agent(a) => Scope::Agent { agent: *a, profile: None },
            CleanTarget::Project(p) => Scope::Project(p.clone()),
        };
        let options = if d.complete {
            Options::complete()
        } else {
            Options { keep_favorites: d.keep_favorites, keep_archived: true, complete: false }
        };
        let mode = if d.backup { Mode::Quarantine } else { Mode::Permanent };
        self.plan_async(scope, mode, options, false);
        // `plan_async` opened the waiting dialog (or refused with a message); either way this dialog is done.
        false
    }

    // ---- worker ----

    fn start_clean(&mut self, req: Request) -> bool {
        if self.clean.is_some() {
            self.error("A history cleanup is already running (Esc cancels it).");
            return false;
        }
        self.clean_seq += 1;
        let id = self.clean_seq;
        let tx = self.tx.clone();
        let notify: Arc<dyn Fn(CleanEvent) + Send + Sync> = Arc::new(move |ev| {
            let _ = tx.send(Msg::Clean(id, ev));
        });
        let job = cleanup::Job::start(req, self.paths.clone(), self.cfg.clone(), notify);
        self.clean = Some(CleanView { id, job, done: 0, total: 0, finished_seen: None });
        true
    }

    /// Plans on the worker; the preview opens when it answers. Esc in the waiting dialog cancels.
    pub(super) fn plan_async(&mut self, scope: Scope, mode: Mode, options: Options, agents_closed: bool) {
        let label = scope.label();
        if self.start_clean(Request::Plan { scope, mode, options, agents_closed }) {
            self.dialog = Some(Dialog::Working { text: format!("Checking {label}… nothing is modified yet. Esc cancels.") });
        }
    }

    pub(super) fn execute_async(&mut self, plan: Plan) {
        let n = plan.deletable_count();
        if self.start_clean(Request::Execute(Box::new(plan))) {
            self.info(format!("Cleaning history: 0/{n} · Esc cancels (conversations already removed stay removed)."));
        }
    }

    pub(super) fn cancel_clean(&mut self) {
        if let Some(c) = &self.clean {
            c.job.cancel();
            self.info(if c.job.executing {
                "Cancelling after the current conversation; completed removals are not reversed."
            } else {
                "Cancelling…"
            });
        }
    }

    pub(super) fn clean_event(&mut self, id: u64, ev: CleanEvent) {
        let Some(c) = self.clean.as_mut().filter(|c| c.id == id) else { return };
        match ev {
            CleanEvent::Progress { done, total } => {
                c.done = done;
                c.total = total;
                let cancelling = c.job.is_cancelled();
                self.info(format!(
                    "Cleaning history: {done}/{total}{}",
                    if cancelling { " · cancelling after the current conversation" } else { " · Esc cancels" }
                ));
            }
            CleanEvent::Planned(res) => {
                let cancelled = c.job.is_cancelled();
                self.clean = None;
                if matches!(self.dialog, Some(Dialog::Working { .. })) {
                    self.dialog = None;
                }
                if cancelled {
                    self.info("Cleanup cancelled; nothing was changed.");
                    return;
                }
                match res {
                    Ok(p) if p.items.is_empty() => self.error("Nothing to delete: no matching conversations are indexed."),
                    Ok(p) => {
                        self.dialog = Some(Dialog::Delete { plan: p, typed: String::new() });
                    }
                    Err(e) => self.error(format!("Could not prepare the cleanup: {e}")),
                }
            }
            CleanEvent::Finished(out) => {
                self.clean = None;
                self.finish_cleanup(*out);
            }
            CleanEvent::Failed(e) => {
                self.clean = None;
                if matches!(self.dialog, Some(Dialog::Working { .. })) {
                    self.dialog = None;
                }
                self.error(format!("History cleanup failed: {e}"));
            }
        }
    }

    pub(super) fn finish_cleanup(&mut self, out: Outcome) {
        self.marked.retain(|m| !out.deleted.contains(m));
        self.reload();
        let clean = out.failed.is_empty() && out.skipped.is_empty() && !out.cancelled;
        if clean {
            self.info(out.summary());
            return;
        }
        self.error(out.summary());
        let mut text = vec![out.summary()];
        for a in &out.by_agent {
            text.push(format!("  {}: removed {}, skipped {}, failed {}", a.agent.label(), a.deleted, a.skipped, a.failed));
        }
        for (_, why) in out.failed.iter().take(5) {
            text.push(format!("  failed: {why}"));
        }
        for (_, why) in out.skipped.iter().filter(|(_, w)| !w.starts_with("cancelled")).take(5) {
            text.push(format!("  skipped: {why}"));
        }
        text.push(String::new());
        text.push("Only the removed conversations' files and AgentTerm's records of them were changed. Nothing else was touched.".into());
        self.dialog = Some(Dialog::Info { title: "Cleanup result".into(), text: text.join("\n") });
    }

    /// A worker that ended without its final message (it panicked) must not block deletions forever.
    pub(super) fn clean_tick(&mut self) {
        let Some(c) = self.clean.as_mut() else { return };
        if !c.job.is_finished() {
            return;
        }
        match c.finished_seen {
            None => c.finished_seen = Some(Instant::now()),
            Some(t) if t.elapsed().as_secs() >= 2 => {
                self.clean = None;
                if matches!(self.dialog, Some(Dialog::Working { .. })) {
                    self.dialog = None;
                }
                self.error("The cleanup worker stopped unexpectedly. Refresh to see what remains.");
                self.dirty = true;
            }
            Some(_) => {}
        }
    }
}
