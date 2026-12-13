//! Directory browser dialog: read-only folder selection reused by the new-session and workspace dialogs.
//! Listings run on a short-lived thread and arrive as `Msg::Dir`, so a slow share never blocks input or rendering.
use super::*;
use crate::dirbrowser::{self, Cursor, Entry, EntryKind, Listing};
use std::path::Path;

#[derive(Clone, Debug)]
pub enum BrowseTarget {
    NewSession { agent: AgentId, profile: Option<String> },
    WorkspaceSlot { ws: Box<Workspace>, is_new: bool, row: usize, agent: AgentId },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowseMode {
    Folder,
    Drives,
    Recent,
}

#[derive(Clone, Debug)]
pub struct Browser {
    pub target: BrowseTarget,
    pub cursor: Cursor,
    pub mode: BrowseMode,
    pub filter: String,
    pub path_input: bool,
    pub path_text: String,
    pub show_hidden: bool,
    /// Selectable rows: the synthetic ones first, then the listing.
    pub rows: Vec<Entry>,
    pub sel: usize,
    pub offset: usize,
    pub loading: bool,
    pub truncated: bool,
    pub error: Option<String>,
    pub seq: u64,
    /// The directory text of the dialog that opened the browser; restored on cancel.
    origin: String,
    recents: Vec<Entry>,
}

impl Browser {
    pub fn title_path(&self) -> String {
        match (self.mode, &self.cursor.path) {
            (BrowseMode::Drives, _) | (_, None) => "Drives".into(),
            (BrowseMode::Recent, _) => "Recent directories and favorite projects".into(),
            (_, Some(p)) => p.to_string_lossy().into_owned(),
        }
    }
}

impl App {
    pub(super) fn open_browser(&mut self, target: BrowseTarget, start: &str) {
        let start_text = start;
        let start_path = PathBuf::from(start.trim());
        let start = if start_path.is_dir() {
            Some(start_path)
        } else {
            crate::platform::home_dir().filter(|h| h.is_dir()).or_else(|| Some(self.cwd.clone()))
        };
        let recents: Vec<Entry> = self
            .project_meta
            .merge(self.store.projects().unwrap_or_default())
            .into_iter()
            .take(30)
            .map(|p| Entry {
                kind: EntryKind::Recent,
                name: format!("{}{}", if p.favorite { "* " } else { "" }, p.display_name()),
                path: p.directory,
            })
            .collect();
        let mut b = Browser {
            target,
            cursor: Cursor::new(start),
            mode: BrowseMode::Folder,
            filter: String::new(),
            path_input: false,
            path_text: String::new(),
            show_hidden: false,
            rows: Vec::new(),
            sel: 0,
            offset: 0,
            loading: false,
            truncated: false,
            error: None,
            seq: 0,
            origin: start_text.to_string(),
            recents,
        };
        self.browser_request(&mut b);
        self.dialog = Some(Dialog::DirBrowser(Box::new(b)));
    }

    /// Starts an asynchronous listing for the browser's current location.
    fn browser_request(&self, b: &mut Browser) {
        b.seq += 1;
        match (b.mode, b.cursor.path.clone()) {
            (BrowseMode::Recent, _) => {
                b.rows = b
                    .recents
                    .iter()
                    .filter(|e| b.filter.is_empty() || e.name.to_lowercase().contains(&b.filter.to_lowercase()))
                    .cloned()
                    .collect();
                b.loading = false;
            }
            (BrowseMode::Drives, _) | (_, None) => {
                b.rows = dirbrowser::drives();
                b.loading = false;
            }
            (BrowseMode::Folder, Some(path)) => {
                b.loading = true;
                let (tx, seq, filter, hidden) = (self.tx.clone(), b.seq, b.filter.clone(), b.show_hidden);
                std::thread::spawn(move || {
                    let _ = tx.send(Msg::Dir(seq, dirbrowser::list_dir(&path, &filter, hidden)));
                });
            }
        }
        b.sel = b.sel.min(b.rows.len().saturating_sub(1));
    }

    pub(super) fn browser_listing(&mut self, seq: u64, listing: Listing) {
        let Some(Dialog::DirBrowser(b)) = &mut self.dialog else { return };
        if b.seq != seq || b.mode != BrowseMode::Folder {
            return; // a newer request (or another mode) superseded this answer
        }
        b.loading = false;
        b.truncated = listing.truncated;
        b.error = listing.error;
        let Some(path) = b.cursor.path.clone() else { return };
        let mut rows = vec![Entry { kind: EntryKind::SelectHere, name: "Select this folder".into(), path: path.clone() }];
        if b.error.is_none() {
            rows.push(Entry { kind: EntryKind::Parent, name: "..".into(), path: path.parent().map(Path::to_path_buf).unwrap_or_default() });
        }
        rows.extend(listing.entries);
        b.rows = rows;
        b.sel = b.sel.min(b.rows.len().saturating_sub(1));
    }

    pub(super) fn browser_key(&mut self, b: &mut Browser, k: KeyEvent) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let n = b.rows.len();
        match k.code {
            KeyCode::Esc => {
                self.browser_close(b, None);
                return false;
            }
            KeyCode::Up => b.sel = b.sel.saturating_sub(1),
            KeyCode::Down => b.sel = (b.sel + 1).min(n.saturating_sub(1)),
            KeyCode::PageUp => b.sel = b.sel.saturating_sub(10),
            KeyCode::PageDown => b.sel = (b.sel + 10).min(n.saturating_sub(1)),
            KeyCode::Home => b.sel = 0,
            KeyCode::End => b.sel = n.saturating_sub(1),
            KeyCode::Tab => {
                b.path_input = !b.path_input;
                b.path_text = b.cursor.path.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            }
            KeyCode::Char('t') if ctrl => {
                b.show_hidden = !b.show_hidden;
                self.browser_request(b);
            }
            KeyCode::Char('d') if ctrl => {
                b.mode = BrowseMode::Drives;
                b.filter.clear();
                b.sel = 0;
                self.browser_request(b);
            }
            KeyCode::Char('o') if ctrl => {
                if let Some(h) = crate::platform::home_dir() {
                    self.browser_go(b, &h);
                }
            }
            KeyCode::Char('r') if ctrl => {
                b.mode = BrowseMode::Recent;
                b.filter.clear();
                b.sel = 0;
                self.browser_request(b);
            }
            KeyCode::Left => self.browser_up(b),
            KeyCode::Backspace if !b.path_input && b.filter.is_empty() => self.browser_up(b),
            KeyCode::Backspace => {
                if b.path_input {
                    b.path_text.pop();
                } else {
                    b.filter.pop();
                    b.sel = 0;
                    self.browser_request(b);
                }
            }
            KeyCode::Enter | KeyCode::Right => {
                if b.path_input && k.code == KeyCode::Enter {
                    let p = PathBuf::from(b.path_text.trim());
                    self.browser_go(b, &p);
                    return true;
                }
                return self.browser_activate(b);
            }
            KeyCode::Char('u') if ctrl => {
                if b.path_input {
                    b.path_text.clear();
                } else {
                    b.filter.clear();
                    self.browser_request(b);
                }
            }
            KeyCode::Char(c) if !ctrl && !c.is_control() => {
                if b.path_input {
                    if b.path_text.chars().count() < 1024 {
                        b.path_text.push(c);
                    }
                } else if b.filter.chars().count() < 100 {
                    b.filter.push(c);
                    b.sel = 0;
                    self.browser_request(b);
                }
            }
            _ => {}
        }
        true
    }

    fn browser_up(&mut self, b: &mut Browser) {
        if b.mode != BrowseMode::Folder {
            b.mode = BrowseMode::Folder;
            if b.cursor.path.is_none() {
                return;
            }
        } else {
            b.cursor.up();
        }
        b.filter.clear();
        b.sel = 0;
        self.browser_request(b);
    }

    /// Jumps to an absolute directory. On failure the error is shown and the current directory stays selected.
    fn browser_go(&mut self, b: &mut Browser, target: &Path) {
        match b.cursor.jump(target) {
            Ok(()) => {
                b.mode = BrowseMode::Folder;
                b.error = None;
                b.filter.clear();
                b.path_input = false;
                b.sel = 0;
                self.browser_request(b);
            }
            Err(e) => b.error = Some(e),
        }
    }

    /// Enter on the highlighted row. Returns whether the dialog stays open.
    pub(super) fn browser_activate(&mut self, b: &mut Browser) -> bool {
        let Some(row) = b.rows.get(b.sel).cloned() else { return true };
        match row.kind {
            EntryKind::SelectHere => {
                let chosen = row.path;
                self.browser_close(b, Some(chosen));
                false
            }
            EntryKind::Parent => {
                self.browser_up(b);
                true
            }
            EntryKind::Drive | EntryKind::Recent => {
                self.browser_go(b, &row.path);
                true
            }
            EntryKind::Dir | EntryKind::Link => {
                match b.cursor.enter(&row.path, row.kind == EntryKind::Link) {
                    Ok(()) => {
                        b.mode = BrowseMode::Folder;
                        b.error = None;
                        b.filter.clear();
                        b.sel = 0;
                        self.browser_request(b);
                    }
                    Err(e) => b.error = Some(e),
                }
                true
            }
        }
    }

    /// Returns to the dialog that opened the browser, with `chosen` applied when given.
    fn browser_close(&mut self, b: &Browser, chosen: Option<PathBuf>) {
        let dir = chosen.map(|p| p.to_string_lossy().into_owned());
        match b.target.clone() {
            BrowseTarget::NewSession { agent, profile } => {
                let dir = dir.unwrap_or_else(|| b.origin.clone());
                self.dialog = Some(Dialog::NewSession { agent, dir, profile });
            }
            BrowseTarget::WorkspaceSlot { mut ws, is_new, row, agent: _ } => {
                if let (Some(d), Some(slot)) = (dir, ws.entries.get_mut(row.wrapping_sub(2))) {
                    slot.dir = d;
                }
                self.dialog = Some(Dialog::WsEdit { ws: *ws, is_new, row, editing: false });
            }
        }
    }
}
