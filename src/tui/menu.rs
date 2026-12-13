//! The shared action surface: context menus and the history toolbar.
//!
//! Both are lists of `(label, Action)` built from the application state. Activating an entry calls `App::perform`, the
//! same dispatcher the keyboard and the buttons use, so there is one implementation of every operation. Entries that
//! cannot run are shown disabled with the reason (never inert, never silently missing when the user could expect them).
use super::app::{Action, App, Hit, View};
use crate::agents::{Capability, adapter_for};
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Session,
    Project,
    Workspace,
    Active,
    Agent,
    Empty,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    pub action: Action,
    /// Why the entry cannot run right now (`None` = enabled).
    pub disabled: Option<String>,
    /// Starts a destructive flow (still behind its own confirmation).
    pub danger: bool,
}

impl Item {
    fn new(label: impl Into<String>, action: Action) -> Item {
        Item { label: label.into(), action, disabled: None, danger: false }
    }
    fn danger(mut self) -> Item {
        self.danger = true;
        self
    }
    fn unless(mut self, why: Option<String>) -> Item {
        self.disabled = why;
        self
    }
}

pub struct Menu {
    pub target: Target,
    pub items: Vec<Item>,
    pub sel: usize,
    /// Where it was opened (the pointer, or the selected row for the keyboard).
    pub anchor: (u16, u16),
    /// Placed rectangle of the last frame (recomputed every frame, so a resize keeps it inside the terminal).
    pub rect: Rect,
    /// First visible item when the terminal is shorter than the menu.
    pub offset: usize,
}

impl Menu {
    pub fn new(target: Target, items: Vec<Item>, anchor: (u16, u16)) -> Menu {
        let sel = items.iter().position(|i| i.disabled.is_none()).unwrap_or(0);
        Menu { target, items, sel, anchor, rect: Rect::default(), offset: 0 }
    }

    /// Rows and columns the menu needs: borders plus the widest label.
    pub fn size(&self) -> (u16, u16) {
        let w = self.items.iter().map(|i| i.label.width()).max().unwrap_or(4) + 4;
        (w as u16, self.items.len() as u16 + 2)
    }

    /// Places the menu next to the pointer and inside `view`; shrinks (and scrolls) when the terminal is small.
    pub fn place(&mut self, view: Rect) {
        let (w, h) = self.size();
        let (w, h) = (w.min(view.width), h.min(view.height));
        let x = self.anchor.0.min(view.x + view.width.saturating_sub(w)).max(view.x);
        // Prefer below the pointer; flip above it when it would not fit and there is more room there.
        let below = view.y + view.height - self.anchor.1.min(view.y + view.height);
        let y = if h <= below {
            self.anchor.1
        } else {
            self.anchor.1.saturating_sub(h).max(view.y).min(view.y + view.height.saturating_sub(h))
        };
        self.rect = Rect { x, y: y.max(view.y), width: w, height: h };
        let visible = self.visible();
        self.offset = self.offset.min(self.items.len().saturating_sub(visible));
        if self.sel < self.offset {
            self.offset = self.sel;
        } else if self.sel >= self.offset + visible {
            self.offset = self.sel + 1 - visible;
        }
    }

    pub fn visible(&self) -> usize {
        (self.rect.height as usize).saturating_sub(2).max(1).min(self.items.len().max(1))
    }

    /// The item under a terminal cell, if the cell is on an item row (not the border).
    pub fn item_at(&self, col: u16, row: u16) -> Option<usize> {
        let r = self.rect;
        let inside = col > r.x && col + 1 < r.x + r.width && row > r.y && row + 1 < r.y + r.height;
        inside.then(|| self.offset + (row - r.y - 1) as usize).filter(|i| *i < self.items.len())
    }

    pub fn contains(&self, col: u16, row: u16) -> bool {
        let r = self.rect;
        col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height
    }

    pub fn step(&mut self, delta: isize) {
        let n = self.items.len() as isize;
        let mut i = self.sel as isize;
        for _ in 0..n {
            i = (i + delta).rem_euclid(n);
            if self.items[i as usize].disabled.is_none() {
                self.sel = i as usize;
                return;
            }
        }
    }
}

impl App {
    pub(super) fn can(&self, agent: crate::domain::AgentId, c: Capability) -> bool {
        adapter_for(&self.adapters, agent).is_some_and(|a| a.capabilities().contains(&c))
    }

    fn delete_problem(&self, agent: crate::domain::AgentId) -> Option<String> {
        (!self.can(agent, Capability::DeleteSession))
            .then(|| format!("{} does not support deleting its history from AgentTerm", agent.label()))
    }

    /// Opens the context menu for what is under `(col,row)`. Right-click first selects the target row, except when the
    /// row already belongs to a multi-selection (then the selection is kept and the menu acts on all of it).
    pub fn open_context_menu(&mut self, col: u16, row: u16) {
        let hit = self.hit_at(col, row);
        let target = match hit {
            Some(Hit::Row { pane, index }) => {
                // Select the row under the pointer. Marks are never changed by a right-click: on a marked row the menu
                // acts on the whole selection, on any other row it acts on that row alone.
                self.focus = if self.view == View::Projects { 1 } else { pane };
                if let Some(p) = self.panes.get_mut(pane) {
                    p.sel = index.min(p.rows.len().saturating_sub(1));
                }
                Target::Session
            }
            Some(Hit::Project(i)) => {
                self.focus = 0;
                self.project_sel = i;
                self.reload();
                Target::Project
            }
            Some(Hit::Aux(i)) => {
                self.aux_sel = i.min(self.aux_len().saturating_sub(1));
                match self.view {
                    View::Workspaces => Target::Workspace,
                    View::Active => Target::Active,
                    View::Agents => Target::Agent,
                    _ => Target::Empty,
                }
            }
            Some(Hit::Search | Hit::Tab(_) | Hit::AgentChip(_) | Hit::PaneSwitch(_)) => return,
            _ => Target::Empty,
        };
        self.show_menu(target, (col, row));
    }

    /// Keyboard equivalent (Menu key or Shift+F10): opens the menu of the selected row at that row.
    pub fn open_menu_for_selection(&mut self) {
        let target = match self.view {
            View::Workspaces => Target::Workspace,
            View::Active => Target::Active,
            View::Agents => Target::Agent,
            View::Dashboard => Target::Empty,
            View::Projects if self.focus == 0 => Target::Project,
            _ => {
                if self.selected().is_some() {
                    Target::Session
                } else {
                    Target::Empty
                }
            }
        };
        let (x, y) = self.pane_areas.iter().find(|(_, f)| *f == self.focus).map(|(r, _)| (r.x + 2, r.y + 2)).unwrap_or((2, 2));
        self.show_menu(target, (x, y));
    }

    fn show_menu(&mut self, target: Target, anchor: (u16, u16)) {
        let items = self.menu_items(target);
        if items.is_empty() {
            return;
        }
        let mut m = Menu::new(target, items, anchor);
        m.place(self.viewport);
        self.menu = Some(m);
        self.dirty = true;
    }

    pub fn menu_items(&self, target: Target) -> Vec<Item> {
        let many = self.marked.len() > 1;
        let mut v: Vec<Item> = Vec::new();
        match target {
            Target::Session => {
                let Some(s) = self.selected().cloned() else { return Vec::new() };
                let in_marks = self.marked.contains(&s.internal_id);
                if many && in_marks {
                    let n = self.marked.len();
                    v.push(Item::new(format!("Delete {n} selected…"), Action::Delete).danger());
                    v.push(Item::new("Clear selection", Action::ClearSelection));
                    v.push(Item::new("Select all visible", Action::SelectAll));
                    v.push(Item::new("Clean up history…", Action::Cleanup).danger());
                    v.push(Item::new("Recover deleted conversations…", Action::Quarantine));
                    return v;
                }
                let resume = self.session_problem(&s);
                v.push(Item::new("Resume", Action::Resume).unless(resume.clone()));
                v.push(Item::new("Preview", Action::Preview));
                v.push(Item::new("New session here", Action::NewSession));
                v.push(Item::new("Add to workspace", Action::Stage).unless(resume));
                v.push(Item::new("Set alias…", Action::Alias));
                v.push(Item::new(if s.favorite { "Remove favorite" } else { "Add favorite" }, Action::Favorite));
                v.push(
                    Item::new("Open project folder", Action::OpenFolder).unless(
                        s.working_directory
                            .as_ref()
                            .is_none_or(|d| !d.is_dir())
                            .then(|| "the project folder is unknown or missing".to_string()),
                    ),
                );
                v.push(Item::new("Copy session ID", Action::CopyId));
                v.push(Item::new(if in_marks { "Unmark" } else { "Mark for bulk action" }, Action::ToggleMark));
                let del = self.delete_problem(s.agent);
                v.push(Item::new("Delete session…", Action::Delete).danger().unless(del.clone()));
                v.push(Item::new(format!("Delete {} history…", s.agent.label()), Action::CleanAgent).danger().unless(del.clone()));
                v.push(
                    Item::new("Delete project history…", Action::CleanProject)
                        .danger()
                        .unless(del.or_else(|| s.working_directory.is_none().then(|| "the project folder is unknown".to_string()))),
                );
            }
            Target::Project => {
                v.push(Item::new("Open folder", Action::OpenFolder));
                v.push(Item::new("New session", Action::NewSession));
                v.push(Item::new("View project sessions", Action::ProjectView));
                v.push(Item::new("Set alias…", Action::Alias));
                v.push(Item::new("Toggle favorite", Action::Favorite));
                v.push(Item::new("Delete project history…", Action::Delete).danger());
            }
            Target::Workspace => {
                v.push(Item::new("Launch", Action::WsLaunch));
                v.push(Item::new("Edit…", Action::WsEdit));
                v.push(Item::new("Rename…", Action::WsRename));
                v.push(Item::new("Duplicate…", Action::WsDuplicate));
                v.push(Item::new("Delete…", Action::WsDelete).danger());
            }
            Target::Active => {
                let running = self.selected_launch().is_some_and(|l| {
                    matches!(
                        l.state,
                        crate::registry::LaunchState::Running
                            | crate::registry::LaunchState::LauncherRunning
                            | crate::registry::LaunchState::Starting
                    )
                });
                v.push(Item::new("Details", Action::ActiveDetails));
                v.push(Item::new("Re-verify", Action::ActiveVerify));
                v.push(
                    Item::new("Forget finished record…", Action::ActiveForget).unless(running.then(|| {
                        "AgentTerm never stops agents; close the agent's own tab (only finished records can be forgotten)".into()
                    })),
                );
            }
            Target::Agent => {
                let Some(r) = self.selected_agent().cloned() else { return Vec::new() };
                let new = (!r.capabilities.contains(&Capability::NewSession) || !r.enabled).then(|| {
                    if r.enabled {
                        format!("{} cannot start sessions from AgentTerm", r.display)
                    } else {
                        format!("{} is disabled in AgentTerm", r.display)
                    }
                });
                v.push(Item::new("New session", Action::AgentNew).unless(new));
                v.push(
                    Item::new("View history", Action::AgentHistory)
                        .unless((!r.functional).then(|| "no history adapter for this agent".into())),
                );
                v.push(Item::new("Refresh agents", Action::AgentsRefresh));
                v.push(Item::new("Configuration (executable path)…", Action::AgentPath));
                v.push(Item::new(if r.enabled { "Disable" } else { "Enable" }, Action::AgentToggle));
                v.push(Item::new("Details", Action::AgentDetails));
                v.push(Item::new(format!("Delete {} history…", r.display), Action::CleanAgent).danger().unless(self.delete_problem(r.id)));
            }
            Target::Empty => {
                if !self.view.is_aux() {
                    v.push(Item::new("New session", Action::NewSession));
                    v.push(Item::new("Refresh", Action::Refresh));
                    v.push(Item::new("Select all visible", Action::SelectAll));
                    v.push(Item::new(if self.scope_cwd { "Show all projects" } else { "Show this folder only" }, Action::ToggleScope));
                    v.push(Item::new(format!("Status: {} (change)", self.archive.label()), Action::CycleArchive));
                    v.push(Item::new(format!("{} (change)", self.sort.label()), Action::CycleSort));
                    if !self.marked.is_empty() {
                        v.push(Item::new("Clear selection", Action::ClearSelection));
                    }
                    v.push(Item::new("Clean up history…", Action::Cleanup).danger());
                    v.push(Item::new("Recover deleted conversations…", Action::Quarantine));
                }
                v.push(Item::new("Settings", Action::Settings));
                v.push(Item::new("Help", Action::Help));
            }
        }
        v
    }

    /// Buttons of the history toolbar for the current context. Only actions that can work here are listed.
    pub fn toolbar_items(&self) -> Vec<Item> {
        if self.view.is_aux() {
            return Vec::new();
        }
        let mut v = vec![Item::new("[New]", Action::NewSession)];
        if let Some(s) = self.selected()
            && self.session_problem_light(s).is_none()
        {
            v.push(Item::new("[Resume]", Action::Resume));
        }
        v.push(Item::new("[Refresh]", Action::Refresh));
        v.push(Item::new("[Select]", Action::SelectAll));
        v.push(Item::new(if self.scope_cwd { "[This folder]" } else { "[All projects]" }, Action::ToggleScope));
        v.push(Item::new(format!("[{}]", self.archive.label()), Action::CycleArchive));
        v.push(Item::new(format!("[{}]", self.sort.label()), Action::CycleSort));
        if self.selected().is_some() {
            v.push(Item::new("[Favorite]", Action::Favorite));
        }
        let can_delete = !self.marked.is_empty()
            || self.selected().is_some_and(|s| self.delete_problem(s.agent).is_none())
            || (self.view == View::Projects && self.focus == 0 && !self.projects.is_empty());
        if can_delete {
            v.push(Item::new("[Delete]", Action::Delete).danger());
        }
        v.push(Item::new("[Clean All]", Action::Cleanup).danger());
        v.push(Item::new("[Recover]", Action::Quarantine));
        if !self.marked.is_empty() {
            v.push(Item::new("[Clear]", Action::ClearSelection));
        }
        v
    }
}

/// Standard base64 (RFC 4648) for the OSC 52 clipboard sequence; no dependency for 15 lines.
pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu(n: usize) -> Menu {
        let items = (0..n).map(|i| Item::new(format!("Item number {i}"), Action::Help)).collect();
        Menu::new(Target::Empty, items, (0, 0))
    }

    #[test]
    fn menus_stay_inside_the_terminal_at_every_corner_and_when_small() {
        let view = Rect { x: 0, y: 0, width: 80, height: 24 };
        for (ax, ay) in [(0, 0), (79, 0), (0, 23), (79, 23), (40, 12), (75, 20)] {
            let mut m = menu(8);
            m.anchor = (ax, ay);
            m.place(view);
            let r = m.rect;
            assert!(r.x + r.width <= 80 && r.y + r.height <= 24, "{ax},{ay}: {r:?}");
            assert_eq!((r.width, r.height), m.size(), "full size when it fits");
        }
        // Flips above the pointer near the bottom edge, opens below it otherwise.
        let mut low = menu(8);
        low.anchor = (10, 22);
        low.place(view);
        assert!(low.rect.y + low.rect.height <= 22 + 1 && low.rect.y < 22);
        let mut high = menu(8);
        high.anchor = (10, 3);
        high.place(view);
        assert_eq!(high.rect.y, 3);
        // A terminal shorter than the menu: the menu shrinks and scrolls with the selection.
        let tiny = Rect { x: 0, y: 0, width: 30, height: 6 };
        let mut m = menu(10);
        m.anchor = (25, 5);
        m.place(tiny);
        assert!(m.rect.height <= 6 && m.rect.x + m.rect.width <= 30 && m.rect.y + m.rect.height <= 6, "{:?}", m.rect);
        assert_eq!(m.visible(), 4);
        m.sel = 9;
        m.place(tiny);
        assert_eq!(m.offset, 6, "the selected item stays visible");
        assert_eq!(m.item_at(m.rect.x + 1, m.rect.y + 1), Some(6));
    }

    #[test]
    fn hit_testing_matches_the_drawn_rows_and_ignores_borders() {
        let mut m = menu(3);
        m.anchor = (10, 5);
        m.place(Rect { x: 0, y: 0, width: 80, height: 24 });
        let r = m.rect;
        assert_eq!(m.item_at(r.x + 2, r.y + 1), Some(0));
        assert_eq!(m.item_at(r.x + 2, r.y + 3), Some(2));
        assert_eq!(m.item_at(r.x + 2, r.y), None, "top border");
        assert_eq!(m.item_at(r.x + 2, r.y + 4), None, "bottom border");
        assert_eq!(m.item_at(r.x, r.y + 1), None, "left border");
        assert!(m.contains(r.x, r.y) && !m.contains(r.x + r.width, r.y));
    }

    #[test]
    fn stepping_skips_disabled_items_and_wraps() {
        let mut m = Menu::new(
            Target::Empty,
            vec![Item::new("a", Action::Help), Item::new("b", Action::Help).unless(Some("no".into())), Item::new("c", Action::Help)],
            (0, 0),
        );
        m.step(1);
        assert_eq!(m.sel, 2);
        m.step(1);
        assert_eq!(m.sel, 0);
        m.step(-1);
        assert_eq!(m.sel, 2);
    }

    #[test]
    fn base64_matches_the_rfc_vectors() {
        for (i, o) in
            [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")]
        {
            assert_eq!(base64(i.as_bytes()), o);
        }
    }
}
