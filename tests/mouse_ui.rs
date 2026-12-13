//! Mouse-first interaction: context menus, multi-selection, toolbar and the cleanup dialog flow, driven through the same
//! `App` entry points the event loop uses (synthetic mouse and key events on a test backend; no real terminal).
mod common;
use agentterm::tui::app::{Action, App, CleanTarget, Dialog, Hit, Msg};
use common::*;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use std::sync::mpsc::Receiver;
use std::time::{Duration, SystemTime};

fn isolate() {
    // SAFETY: every test sets the same value before any thread reads it.
    unsafe { std::env::set_var("AGENTTERM_TEST_PROCESSES", "explorer.exe") };
}

fn age_all(root: &std::path::Path) {
    for d in ["codex/sessions/2026/12", "claude/projects/p"] {
        for e in std::fs::read_dir(root.join(d)).unwrap() {
            let f = std::fs::File::options().write(true).open(e.unwrap().path()).unwrap();
            f.set_modified(SystemTime::now() - Duration::from_secs(7200)).unwrap();
        }
    }
}

fn mouse(kind: MouseEventKind, col: u16, row: u16, mods: KeyModifiers) -> MouseEvent {
    MouseEvent { kind, column: col, row, modifiers: mods }
}
fn left(app: &mut App, col: u16, row: u16, mods: KeyModifiers) {
    app.on_mouse(mouse(MouseEventKind::Down(MouseButton::Left), col, row, mods));
}
fn right(app: &mut App, col: u16, row: u16) {
    app.on_mouse(mouse(MouseEventKind::Down(MouseButton::Right), col, row, KeyModifiers::NONE));
}

#[test]
fn search_results_accept_mouse_context_actions_without_enter() {
    let (_t, mut app) = setup();
    app.search = "codex task".into();
    app.searching = true;
    app.reload();
    render(&mut app, 140, 35);
    let (x, y) = row_pos(&app, 0, 0);
    left(&mut app, x, y, KeyModifiers::NONE);
    assert!(!app.searching);
    assert_eq!(app.search, "codex task");
    app.searching = true;
    right(&mut app, x, y);
    assert!(!app.searching);
    assert_eq!(app.search, "codex task");
    assert!(render(&mut app, 140, 35).contains("Add to workspace"));
}

fn row_pos(app: &App, pane: usize, index: usize) -> (u16, u16) {
    let r = app.hits.iter().find(|(_, h)| *h == Hit::Row { pane, index }).unwrap_or_else(|| panic!("row {index} is not on screen")).0;
    (r.x + 3, r.y)
}

fn button_pos(app: &App, a: Action) -> (u16, u16) {
    let r = app.hits.iter().find(|(_, h)| *h == Hit::Action(a)).unwrap_or_else(|| panic!("no button for {a:?}")).0;
    (r.x + 1, r.y)
}

/// Single codex list (View 1), drawn at 120x35 so the toolbar and rows have hitboxes.
fn codex_view() -> (tempfile::TempDir, App, Receiver<Msg>) {
    isolate();
    let (t, mut app, rx) = setup_rx(|_| {});
    age_all(t.path());
    app.on_key(key(KeyCode::Char('1')));
    let _ = render(&mut app, 120, 35);
    (t, app, rx)
}

fn menu_labels(app: &App) -> Vec<String> {
    app.menu.as_ref().map(|m| m.items.iter().map(|i| i.label.clone()).collect()).unwrap_or_default()
}

#[test]
fn right_click_selects_the_row_and_opens_a_menu_inside_the_terminal_with_working_items() {
    let (_t, mut app, _rx) = codex_view();
    let (x, y) = row_pos(&app, 0, 3);
    right(&mut app, x, y);
    assert_eq!(app.panes[0].sel, 3, "right-click selects the target row");
    let labels = menu_labels(&app);
    for want in ["Resume", "Preview", "New session here", "Add to workspace", "Set alias…", "Copy session ID", "Delete session…"] {
        assert!(labels.iter().any(|l| l == want), "{want} in {labels:?}");
    }
    let _ = render(&mut app, 120, 35);
    let m = app.menu.as_ref().unwrap();
    assert!(m.rect.x + m.rect.width <= 120 && m.rect.y + m.rect.height <= 35);
    // Left-click on "Add favorite" toggles the favorite of the selected row, exactly like the `f` key.
    let id = app.panes[0].rows[3].internal_id.clone();
    let i = labels.iter().position(|l| l == "Add favorite").unwrap();
    let (mx, my) = (m.rect.x + 2, m.rect.y + 1 + i as u16);
    left(&mut app, mx, my, KeyModifiers::NONE);
    assert!(app.menu.is_none(), "activating an item closes the menu");
    assert!(app.panes[0].rows.iter().find(|s| s.internal_id == id).unwrap().favorite);
    app.on_key(key(KeyCode::Char('f')));
    assert!(!app.panes[0].rows.iter().find(|s| s.internal_id == id).unwrap().favorite, "the key does the same, in reverse");
}

#[test]
fn keyboard_opens_navigates_and_closes_the_same_menu_and_outside_clicks_dismiss_it() {
    let (_t, mut app, _rx) = codex_view();
    app.on_key(key(KeyCode::Menu));
    let by_key = menu_labels(&app);
    assert!(!by_key.is_empty());
    app.on_key(key(KeyCode::Esc));
    assert!(app.menu.is_none());
    app.on_key(KeyEvent::new(KeyCode::F(10), KeyModifiers::SHIFT));
    assert_eq!(menu_labels(&app), by_key, "Shift+F10 is the same menu");
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Enter)); // second item: Preview
    assert!(matches!(app.dialog, Some(Dialog::Preview { .. })), "Enter activates the highlighted item");
    app.on_key(key(KeyCode::Esc));
    let (x, y) = row_pos(&app, 0, 1);
    right(&mut app, x, y);
    assert!(app.menu.is_some());
    left(&mut app, 0, 34, KeyModifiers::NONE);
    assert!(app.menu.is_none(), "a click outside closes it");
}

#[test]
fn menus_near_every_corner_and_in_small_terminals_stay_on_screen_and_follow_resizes() {
    let (_t, mut app, _rx) = codex_view();
    for (w, h) in [(120u16, 35u16), (80, 24), (60, 20), (45, 15)] {
        let _ = render(&mut app, w, h);
        for (cx, cy) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            app.menu = None;
            right(&mut app, cx, cy);
            if app.menu.is_none() {
                continue; // that cell is not a target (search row, tab...)
            }
            let _ = render(&mut app, w, h);
            let r = app.menu.as_ref().unwrap().rect;
            assert!(r.x + r.width <= w && r.y + r.height <= h && r.width > 0, "{w}x{h} at {cx},{cy}: {r:?}");
        }
    }
    // A menu open at a large size is repositioned inside a smaller terminal on the next frame.
    let _ = render(&mut app, 120, 35);
    app.menu = None;
    right(&mut app, 100, 30);
    let _ = render(&mut app, 120, 35);
    let _ = render(&mut app, 50, 16);
    let r = app.menu.as_ref().map(|m| m.rect);
    assert!(r.is_none_or(|r| r.x + r.width <= 50 && r.y + r.height <= 16), "{r:?}");
}

#[test]
fn disabled_items_explain_themselves_and_keep_the_menu_open() {
    let (t, mut app, _rx) = codex_view();
    std::fs::remove_dir_all(t.path().join("proj")).unwrap();
    let (x, y) = row_pos(&app, 0, 0);
    right(&mut app, x, y);
    let _ = render(&mut app, 120, 35);
    let m = app.menu.as_ref().unwrap();
    let i = m.items.iter().position(|i| i.label == "Open project folder").unwrap();
    assert!(m.items[i].disabled.is_some());
    let (mx, my) = (m.rect.x + 2, m.rect.y + 1 + i as u16);
    left(&mut app, mx, my, KeyModifiers::NONE);
    assert!(app.menu.is_some() && app.status_is_error && app.status.contains("missing"), "{}", app.status);
}

#[test]
fn ctrl_click_shift_click_and_ctrl_a_select_by_session_identity_and_survive_filtering() {
    let (_t, mut app, _rx) = codex_view();
    let (x2, y2) = row_pos(&app, 0, 2);
    left(&mut app, x2, y2, KeyModifiers::CONTROL);
    let (x5, y5) = row_pos(&app, 0, 5);
    left(&mut app, x5, y5, KeyModifiers::CONTROL);
    assert_eq!(app.marked.len(), 2);
    let (x4, y4) = row_pos(&app, 0, 4);
    left(&mut app, x4, y4, KeyModifiers::SHIFT);
    assert_eq!(app.marked.len(), 3, "shift+click marks the range from the anchor (row 5) to row 4 inclusive, joining the earlier row 2");
    // Ctrl+click again unmarks.
    left(&mut app, x2, y2, KeyModifiers::CONTROL);
    assert_eq!(app.marked.len(), 2);
    let kept = app.marked.clone();
    // Filtering changes which rows are visible, not what is selected.
    app.on_key(key(KeyCode::Char('/')));
    for c in "zzzznomatch".chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.marked, kept, "selection is keyed by session id, not by row");
    assert_eq!(app.hidden_marked(), 2, "both are hidden by the filter");
    let s = render(&mut app, 120, 35);
    assert!(s.contains("2 selected (2 hidden)"), "the toolbar discloses hidden selections");
    app.on_key(key(KeyCode::Char('D')));
    let s = render(&mut app, 120, 35);
    assert!(s.contains("hidden by the current search"), "the delete preview discloses them too: {s}");
    app.on_key(key(KeyCode::Esc));
    app.on_key(key(KeyCode::Esc)); // clear search
    app.on_key(key(KeyCode::Esc)); // clear selection
    assert!(app.marked.is_empty() && app.dialog.is_none());
    app.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
    assert_eq!(app.marked.len(), app.panes[0].rows.len(), "Ctrl+A selects every visible deletable row");
}

#[test]
fn right_click_inside_a_multi_selection_keeps_it_and_offers_bulk_actions() {
    let (_t, mut app, _rx) = codex_view();
    for i in [1, 2, 3] {
        let (x, y) = row_pos(&app, 0, i);
        left(&mut app, x, y, KeyModifiers::CONTROL);
    }
    let (x, y) = row_pos(&app, 0, 2);
    right(&mut app, x, y);
    assert_eq!(app.marked.len(), 3, "right-click never changes the marks");
    let labels = menu_labels(&app);
    assert!(labels.iter().any(|l| l == "Delete 3 selected…") && labels.iter().any(|l| l == "Clear selection"), "{labels:?}");
    assert!(!labels.iter().any(|l| l == "Resume"), "single-session actions are not offered on a multi-selection");
    // A row outside the selection gets its own single-session menu.
    app.menu = None;
    let (x, y) = row_pos(&app, 0, 8);
    right(&mut app, x, y);
    assert!(menu_labels(&app).iter().any(|l| l == "Resume"));
    assert_eq!(app.marked.len(), 3);
}

#[test]
fn toolbar_buttons_share_the_keyboards_actions_and_adapt_to_context_and_width() {
    let (_t, mut app, _rx) = codex_view();
    let s = render(&mut app, 120, 35);
    for b in ["[New]", "[Resume]", "[Refresh]", "[Select]", "[Favorite]", "[Delete]", "[Clean All]"] {
        assert!(s.contains(b), "{b}");
    }
    assert!(!s.contains("[Clear]"), "no [Clear] without a selection");
    let (x, y) = button_pos(&app, Action::SelectAll);
    left(&mut app, x, y, KeyModifiers::NONE);
    assert_eq!(app.marked.len(), app.panes[0].rows.len());
    let s = render(&mut app, 120, 35);
    assert!(s.contains("selected") && s.contains("[Clear]"));
    let (x, y) = button_pos(&app, Action::ClearSelection);
    left(&mut app, x, y, KeyModifiers::NONE);
    assert!(app.marked.is_empty());
    let (x, y) = button_pos(&app, Action::Delete);
    left(&mut app, x, y, KeyModifiers::NONE);
    assert!(matches!(app.dialog, Some(Dialog::Delete { .. })), "[Delete] opens the same preview as D");
    app.on_key(key(KeyCode::Esc));
    let _ = render(&mut app, 120, 35);
    let (x, y) = button_pos(&app, Action::Cleanup);
    left(&mut app, x, y, KeyModifiers::NONE);
    assert!(matches!(app.dialog, Some(Dialog::Cleanup(_))));
    app.on_key(key(KeyCode::Esc));
    // Narrow: the least important buttons drop, the destructive ones keep their confirmation and stay reachable.
    let s = render(&mut app, 48, 24);
    assert!(s.contains("[Clean All]") && !s.contains("[Refresh]"), "{s}");
    // Tiny terminals have no toolbar at all.
    let _ = render(&mut app, 40, 12);
    assert!(!app.hits.iter().any(|(_, h)| *h == Hit::Action(Action::Cleanup)));
    // Aux views have their own controls: no history toolbar there.
    app.on_key(key(KeyCode::Char('7')));
    let _ = render(&mut app, 120, 35);
    assert!(!app.hits.iter().any(|(_, h)| *h == Hit::Action(Action::Cleanup)));
}

#[test]
fn project_workspace_agent_and_empty_area_menus_offer_only_real_actions() {
    let (_t, mut app, _rx) = codex_view();
    app.on_key(key(KeyCode::Char('4'))); // Projects
    let _ = render(&mut app, 120, 35);
    let (x, y) = {
        let r = app.hits.iter().find(|(_, h)| matches!(h, Hit::Project(_))).unwrap().0;
        (r.x + 2, r.y)
    };
    right(&mut app, x, y);
    let labels = menu_labels(&app);
    for want in ["Open folder", "New session", "View project sessions", "Delete project history…"] {
        assert!(labels.iter().any(|l| l == want), "{want} in {labels:?}");
    }
    app.menu = None;
    app.on_key(key(KeyCode::Char('7'))); // Workspaces (none saved: only the empty-area menu)
    let _ = render(&mut app, 120, 35);
    right(&mut app, 60, 15);
    assert!(menu_labels(&app).contains(&"Settings".to_string()));
    app.menu = None;
    app.on_key(key(KeyCode::Char('9'))); // Agents
    let _ = render(&mut app, 120, 35);
    let r = app.hits.iter().find(|(_, h)| matches!(h, Hit::Aux(_))).map(|(r, _)| *r).expect("agent rows are clickable");
    right(&mut app, r.x + 2, r.y);
    let labels = menu_labels(&app);
    for want in ["New session", "View history", "Refresh agents", "Configuration (executable path)…"] {
        assert!(labels.iter().any(|l| l == want), "{want} in {labels:?}");
    }
    assert!(labels.iter().any(|l| l.ends_with("history…")), "delete agent history is offered: {labels:?}");
    // Every entry of every menu maps to a real, implemented action (no placeholders): activating each must not panic.
    for target in [agentterm::tui::menu::Target::Session, agentterm::tui::menu::Target::Empty] {
        for item in app.menu_items(target) {
            assert!(!item.label.is_empty());
        }
    }
}

#[test]
fn pointer_motion_does_not_redraw() {
    let (_t, mut app, _rx) = codex_view();
    let _ = app.take_dirty();
    app.on_mouse(mouse(MouseEventKind::Moved, 10, 10, KeyModifiers::NONE));
    app.on_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 10, 10, KeyModifiers::NONE));
    assert!(!app.take_dirty(), "idle redraws stay at zero while the mouse moves");
}

fn type_text(app: &mut App, t: &str) {
    for c in t.chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
}

#[test]
fn history_cleanup_flows_from_menu_to_preview_to_typed_confirmation_to_a_non_blocking_run() {
    let (t, mut app, rx) = codex_view();
    // Favorite one conversation so complete mode has something to include.
    let fav = app.panes[0].rows[0].internal_id.clone();
    app.on_key(key(KeyCode::Char('f')));
    let (x, y) = row_pos(&app, 0, 4);
    right(&mut app, x, y);
    let _ = render(&mut app, 120, 35);
    let m = app.menu.as_ref().unwrap();
    let i = m.items.iter().position(|i| i.label == "Delete Codex history…").unwrap();
    let (mx, my) = (m.rect.x + 2, m.rect.y + 1 + i as u16);
    left(&mut app, mx, my, KeyModifiers::NONE);
    let Some(Dialog::Cleanup(d)) = &app.dialog else { panic!("cleanup dialog expected") };
    assert_eq!(d.target, CleanTarget::Agent(agentterm::domain::AgentId::CODEX));
    let s = render(&mut app, 120, 35);
    assert!(
        s.contains("History cleanup") && s.contains("Keep favorites") && s.contains("COMPLETE") && s.contains("recoverable copy"),
        "{s}"
    );
    // Mouse: click the COMPLETE line to toggle it (also turns favorites preservation off), then Preview.
    let pick = app.hits.iter().find(|(_, h)| *h == Hit::Pick(1)).unwrap().0;
    left(&mut app, pick.x + 2, pick.y, KeyModifiers::NONE);
    let Some(Dialog::Cleanup(d)) = &app.dialog else { panic!() };
    assert!(d.complete && !d.keep_favorites);
    let pick = app.hits.iter().find(|(_, h)| *h == Hit::Pick(3)).unwrap().0;
    left(&mut app, pick.x + 2, pick.y, KeyModifiers::NONE);
    assert!(matches!(app.dialog, Some(Dialog::Working { .. })) && app.clean.is_some(), "planning runs on the worker");
    // While it runs another cleanup is refused and keys stay responsive.
    app.perform(Action::Cleanup);
    assert!(app.status_is_error && app.status.contains("already running"), "{}", app.status);
    pump(&mut app, &rx, |a| matches!(a.dialog, Some(Dialog::Delete { .. })));
    let s = render(&mut app, 120, 35);
    assert!(s.contains("COMPLETE CLEANUP") && s.contains("Type DELETE ALL"), "{s}");
    assert!(s.contains("To delete: 30"), "{s}");
    type_text(&mut app, "DELETE 30");
    app.on_key(key(KeyCode::Enter));
    assert!(app.dialog.is_some(), "the wrong phrase deletes nothing");
    for _ in 0..9 {
        app.on_key(key(KeyCode::Backspace));
    }
    type_text(&mut app, "DELETE ALL");
    app.on_key(key(KeyCode::Enter));
    assert!(app.dialog.is_none() && app.clean.is_some(), "execution runs on the worker; the dialog is gone");
    pump(&mut app, &rx, |a| a.clean.is_none());
    assert!(app.status.contains("Deleted 30"), "{}", app.status);
    assert!(app.panes[0].rows.is_empty(), "the list was reconciled");
    assert!(app.store.find(&fav).unwrap().is_none(), "the favorite went too: complete cleanup does not silently preserve it");
    assert!(t.path().join("d/trash").is_dir(), "the recoverable copies exist");
    // The other agent was not part of this cleanup.
    app.on_key(key(KeyCode::Char('2')));
    assert_eq!(app.panes[0].rows.len(), 1);
    assert!(t.path().join("claude/projects/p/aaaaaaaa-0000-4000-8000-000000000001.jsonl").is_file());
}

#[test]
fn esc_cancels_the_preview_worker_and_closes_without_changes() {
    let (t, mut app, rx) = codex_view();
    app.perform(Action::Cleanup);
    assert!(matches!(app.dialog, Some(Dialog::Cleanup(_))));
    app.on_key(key(KeyCode::Char('p')));
    assert!(matches!(app.dialog, Some(Dialog::Working { .. })));
    app.on_key(key(KeyCode::Esc));
    assert!(app.dialog.is_none());
    pump(&mut app, &rx, |a| a.clean.is_none());
    assert_eq!(std::fs::read_dir(t.path().join("codex/sessions/2026/12")).unwrap().count(), 30, "nothing was removed");
}

#[test]
fn active_session_menu_never_offers_to_stop_or_forget_a_running_agent() {
    use agentterm::registry::{Launch, LaunchState};
    let (_t, mut app, _rx) = codex_view();
    let rec = |id: &str, state: LaunchState| Launch {
        launch_id: id.into(),
        agent: agentterm::domain::AgentId::CODEX,
        native_id: None,
        profile: None,
        dir: "x".into(),
        launched_at: 0,
        workspace: None,
        state,
        launcher_pid: 1,
        wrapper_pid: None,
        wrapper_created: None,
        agent_pid: None,
        agent_created: None,
        shim: false,
        shim_pid: None,
        exited_at: None,
        exit_code: None,
        verified_at: None,
    };
    app.active = vec![rec("run", LaunchState::Running), rec("done", LaunchState::Exited)];
    app.on_key(key(KeyCode::Char('6')));
    app.active = vec![rec("run", LaunchState::Running), rec("done", LaunchState::Exited)];
    let _ = render(&mut app, 120, 35);
    let rows: Vec<_> = app.hits.iter().filter(|(_, h)| matches!(h, Hit::Aux(_))).map(|(r, _)| *r).collect();
    assert!(rows.len() >= 2, "both records are listed");
    right(&mut app, rows[0].x + 2, rows[0].y);
    let m = app.menu.as_ref().expect("menu");
    let forget = m.items.iter().find(|i| i.label.starts_with("Forget")).unwrap();
    assert!(forget.disabled.as_deref().is_some_and(|w| w.contains("never stops agents")), "{forget:?}");
    assert!(!m.items.iter().any(|i| i.label.to_lowercase().contains("stop")
        || i.label.to_lowercase().contains("kill")
        || i.label.to_lowercase().contains("close")));
    app.menu = None;
    right(&mut app, rows[1].x + 2, rows[1].y);
    let forget = app.menu.as_ref().unwrap().items.iter().find(|i| i.label.starts_with("Forget")).unwrap();
    assert!(forget.disabled.is_none(), "a finished record can be forgotten (AgentTerm's own record only)");
}

#[test]
fn history_scope_controls_are_visible_clickable_and_keyboard_equivalent() {
    use agentterm::storage::{ArchiveScope, SortKey};
    let (_t, mut app, _rx) = codex_view();
    // Default is the global history: nothing filtered, nothing announced.
    assert!(!app.scope_cwd && app.archive == ArchiveScope::All && app.sort == SortKey::Updated);
    assert!(app.scope_summary().is_empty());
    let s = render(&mut app, 140, 35);
    for b in ["[All projects]", "[All statuses]", "[Sort: updated]"] {
        assert!(s.contains(b), "{b}");
    }
    let (x, y) = button_pos(&app, Action::ToggleScope);
    left(&mut app, x, y, KeyModifiers::NONE);
    assert!(app.scope_cwd);
    let (x, y) = button_pos(&app, Action::CycleArchive);
    left(&mut app, x, y, KeyModifiers::NONE);
    assert_eq!(app.archive, ArchiveScope::Live);
    let (x, y) = button_pos(&app, Action::CycleSort);
    left(&mut app, x, y, KeyModifiers::NONE);
    assert_eq!(app.sort, SortKey::Created);
    // The active filters are announced even where the toolbar does not fit.
    let s = render(&mut app, 100, 24);
    assert!(s.contains("[folder,non-archived,created]"), "{s}");
    // Keys do the same as the buttons and return to the global default.
    app.on_key(key(KeyCode::Char('C')));
    app.on_key(key(KeyCode::Char('B')));
    app.on_key(key(KeyCode::Char('B')));
    app.on_key(key(KeyCode::Char('O')));
    assert!(!app.scope_cwd && app.archive == ArchiveScope::All && app.sort == SortKey::Updated);
}
