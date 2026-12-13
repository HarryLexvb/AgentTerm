//! Command palette, settings editor and export dialog.
//!
//! The palette runs typed `PaletteAction`s only; it never executes arbitrary commands.
use super::*;
use crate::export::{self, Format};
use crate::settings::{self, Setting};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteAction {
    Go(View),
    SearchHistory,
    ResumeSelected,
    NewSession,
    CreateWorkspace,
    Refresh,
    ToggleSync,
    SelectTheme,
    Settings,
    Diagnostics,
    Recover,
    ExportConversation,
    Profiles,
    DeleteAgentHistory(AgentId),
    Help,
    Quit,
}

impl PaletteAction {
    pub fn label(self) -> String {
        match self {
            PaletteAction::Go(v) => format!("Go to {}", v.label()),
            PaletteAction::SearchHistory => "Search history".into(),
            PaletteAction::ResumeSelected => "Resume selected session".into(),
            PaletteAction::NewSession => "New session".into(),
            PaletteAction::CreateWorkspace => "Create dual-agent workspace".into(),
            PaletteAction::Refresh => "Refresh index".into(),
            PaletteAction::ToggleSync => "Pause / resume live sync".into(),
            PaletteAction::SelectTheme => "Select theme".into(),
            PaletteAction::Settings => "Open settings".into(),
            PaletteAction::Diagnostics => "Show diagnostics".into(),
            PaletteAction::Recover => "Recover deleted conversations".into(),
            PaletteAction::ExportConversation => "Export selected conversation".into(),
            PaletteAction::Profiles => "Profiles and accounts".into(),
            PaletteAction::DeleteAgentHistory(a) => format!("Delete all {} conversations...", a.label()),
            PaletteAction::Help => "Help and keys".into(),
            PaletteAction::Quit => "Quit AgentTerm".into(),
        }
    }
}

/// Every action, in display order.
pub fn all_actions() -> Vec<PaletteAction> {
    let mut v = vec![PaletteAction::Go(View::Dashboard)];
    v.extend(VIEWS.iter().filter(|x| **x != View::Dashboard).map(|x| PaletteAction::Go(*x)));
    v.extend([
        PaletteAction::SearchHistory,
        PaletteAction::ResumeSelected,
        PaletteAction::NewSession,
        PaletteAction::CreateWorkspace,
        PaletteAction::Refresh,
        PaletteAction::ToggleSync,
        PaletteAction::SelectTheme,
        PaletteAction::Settings,
        PaletteAction::Diagnostics,
        PaletteAction::Recover,
        PaletteAction::ExportConversation,
        PaletteAction::Profiles,
        PaletteAction::DeleteAgentHistory(AgentId::CODEX),
        PaletteAction::DeleteAgentHistory(AgentId::CLAUDE),
        PaletteAction::Help,
        PaletteAction::Quit,
    ]);
    v
}

/// Actions whose label contains every whitespace-separated word of `query` (case-insensitive).
pub fn palette_items(query: &str) -> Vec<PaletteAction> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    all_actions()
        .into_iter()
        .filter(|a| {
            let l = a.label().to_lowercase();
            words.iter().all(|w| l.contains(w))
        })
        .collect()
}

#[derive(Clone, Debug)]
pub struct ExportDialog {
    pub session: Session,
    pub format: Format,
    pub dest: String,
    pub error: Option<String>,
}

impl App {
    pub(super) fn open_palette(&mut self) {
        self.dialog = Some(Dialog::Palette { query: String::new(), sel: 0 });
    }

    pub(super) fn palette_key(&mut self, query: &mut String, sel: &mut usize, k: KeyEvent) -> bool {
        let n = palette_items(query).len();
        match k.code {
            KeyCode::Esc => return false,
            KeyCode::Up => *sel = sel.saturating_sub(1),
            KeyCode::Down => *sel = (*sel + 1).min(n.saturating_sub(1)),
            KeyCode::PageUp => *sel = sel.saturating_sub(self.dialog_page.max(1)),
            KeyCode::PageDown => *sel = (*sel + self.dialog_page.max(1)).min(n.saturating_sub(1)),
            KeyCode::Home => *sel = 0,
            KeyCode::End => *sel = n.saturating_sub(1),
            KeyCode::Enter => {
                if let Some(a) = palette_items(query).get(*sel).copied() {
                    self.run_palette_action(a);
                    return false;
                }
            }
            c => {
                edit_text(query, c, k.modifiers);
                *sel = 0;
            }
        }
        true
    }

    /// The single dispatch point for palette actions (also used by tests).
    pub fn run_palette_action(&mut self, a: PaletteAction) {
        self.dialog = None;
        match a {
            PaletteAction::Go(v) => self.set_view(v),
            PaletteAction::SearchHistory => {
                if self.view.is_aux() {
                    self.set_view(View::Unified);
                }
                self.searching = true;
            }
            PaletteAction::ResumeSelected => self.resume_selected(),
            PaletteAction::NewSession => self.open_new_session(),
            PaletteAction::CreateWorkspace => self.open_workspace(),
            PaletteAction::Refresh => self.start_refresh(),
            PaletteAction::ToggleSync => self.toggle_sync_pause(),
            PaletteAction::SelectTheme => self.open_theme(),
            PaletteAction::Settings => self.open_settings(),
            PaletteAction::Recover => self.open_quarantine(),
            PaletteAction::Diagnostics => {
                let text = crate::doctor::report(&self.paths, &Ok(self.cfg.clone()), &self.adapters);
                self.dialog = Some(Dialog::Info { title: "Diagnostics".into(), text });
            }
            PaletteAction::ExportConversation => self.open_export(),
            PaletteAction::Profiles => self.open_profiles(),
            PaletteAction::DeleteAgentHistory(agent) => self.start_delete(crate::deletion::Scope::Agent { agent, profile: None }),
            PaletteAction::Help => self.dialog = Some(Dialog::Help { scroll: 0 }),
            PaletteAction::Quit => self.quit = true,
        }
    }

    // ---- settings ----

    pub(super) fn open_settings(&mut self) {
        let note = match Config::load(&self.paths.config_file) {
            Ok(_) => String::new(),
            Err(e) => format!("The config file has errors; changes are disabled until it is fixed: {e}"),
        };
        self.dialog = Some(Dialog::Settings { sel: 0, edit: None, note });
    }

    pub(super) fn settings_key(&mut self, sel: &mut usize, edit: &mut Option<String>, note: &mut String, k: KeyEvent) -> bool {
        let n = settings::ALL.len();
        if let Some(text) = edit {
            match k.code {
                KeyCode::Esc => *edit = None,
                KeyCode::Enter => {
                    let v = text.clone();
                    *edit = None;
                    self.save_setting(settings::ALL[*sel], &v, note);
                }
                c => edit_text(text, c, k.modifiers),
            }
            return true;
        }
        let s = settings::ALL[*sel];
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => return false,
            KeyCode::Up | KeyCode::Char('k') => *sel = sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => *sel = (*sel + 1).min(n - 1),
            KeyCode::Home => *sel = 0,
            KeyCode::End => *sel = n - 1,
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') | KeyCode::Enter => {
                let step = if k.code == KeyCode::Left { -1 } else { 1 };
                let cur = s.current(&self.cfg);
                match s.cycle(&cur, step) {
                    Some(next) => self.save_setting(s, &next, note),
                    None if k.code == KeyCode::Enter => *edit = Some(cur),
                    None => {}
                }
            }
            _ => {}
        }
        true
    }

    fn save_setting(&mut self, s: Setting, value: &str, note: &mut String) {
        match settings::save(&self.paths.config_file, s, value) {
            Ok(cfg) => {
                self.cfg = cfg;
                if s == Setting::Theme
                    && let Some(id) = ThemeId::parse(value)
                {
                    self.theme = self.theme.with_id(id);
                }
                *note = if s.restart_required() {
                    format!("{} saved. Restart AgentTerm for it to take effect.", s.label())
                } else {
                    format!("{} saved and applied.", s.label())
                };
            }
            Err(e) => *note = format!("Not saved: {e}"),
        }
    }

    // ---- export ----

    pub(super) fn open_export(&mut self) {
        if self.cfg.metadata_only {
            self.error("metadata_only is enabled, so message text is never read and cannot be exported.");
            return;
        }
        match self.selected().cloned() {
            Some(session) => {
                self.dialog =
                    Some(Dialog::Export(Box::new(ExportDialog { session, format: Format::Markdown, dest: String::new(), error: None })))
            }
            None => self.error("No session selected."),
        }
    }

    pub(super) fn export_key(&mut self, d: &mut ExportDialog, k: KeyEvent) -> bool {
        match k.code {
            KeyCode::Esc => return false,
            KeyCode::Tab | KeyCode::F(2) => {
                d.format = match d.format {
                    Format::Markdown => Format::Text,
                    Format::Text => Format::Json,
                    Format::Json => Format::Markdown,
                };
            }
            KeyCode::Enter => {
                let dest = PathBuf::from(d.dest.trim());
                match export::export_session(&self.adapters, &d.session, d.format, &dest, self.cfg.metadata_only) {
                    Ok(st) => {
                        self.info(format!("Exported {} messages to {}", st.messages, dest.display()));
                        return false;
                    }
                    Err(e) => d.error = Some(e.to_string()),
                }
            }
            c => {
                d.error = None;
                edit_text(&mut d.dest, c, k.modifiers);
            }
        }
        true
    }
}
