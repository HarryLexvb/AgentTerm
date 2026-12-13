//! TUI state transitions and rendering on a headless backend.
mod common;
use agentterm::tui::app::{App, Dialog, Hit, View};
use common::{key, render, setup};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use std::fs;

#[test]
fn renders_at_all_sizes_without_panicking() {
    let (_t, mut app) = setup();
    for (w, h) in [(160, 50), (120, 35), (80, 24), (60, 20), (40, 14), (32, 12), (20, 8), (5, 3), (200, 10)] {
        for v in [View::Dual, View::Codex, View::Claude, View::Unified, View::Projects, View::Favorites] {
            app.set_view(v);
            let _ = render(&mut app, w, h);
        }
    }
}

#[test]
fn dual_layout_shows_both_agents_and_counts() {
    let (_t, mut app) = setup();
    let s = render(&mut app, 140, 40);
    assert!(s.contains(&format!("AgentTerm v{}", agentterm::VERSION)));
    assert!(s.contains("CODEX (30)") && s.contains("CLAUDE CODE (1)"), "{s}");
    assert!(s.contains("claude question"));
    assert!(s.contains("Details") && s.contains("Resume"), "{s}");
    assert!(s.contains("[Enter Resume]"));
}

#[test]
fn navigation_search_and_views() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Down));
    assert_eq!(app.panes[0].sel, 2);
    app.on_key(key(KeyCode::Tab));
    assert_eq!(app.focus, 1);
    assert_eq!(app.selected().unwrap().title.as_deref(), Some("claude question"));
    app.on_key(key(KeyCode::Char('3')));
    assert_eq!(app.view, View::Unified);
    assert_eq!(app.panes[0].rows.len(), 31);
    app.on_key(key(KeyCode::Char('/')));
    assert!(app.searching);
    for c in "claude answer".chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
    assert_eq!(app.panes[0].rows.len(), 1, "full-text search over message text");
    // Letters are text, not commands, while searching.
    assert!(!app.quit && app.search == "claude answer");
    app.on_key(key(KeyCode::Esc));
    assert!(!app.searching && app.search.is_empty());
    assert_eq!(app.panes[0].rows.len(), 31);
    app.on_key(key(KeyCode::Char('4')));
    assert_eq!(app.view, View::Projects);
    assert_eq!(app.projects.len(), 1);
    assert_eq!(app.panes[0].rows.len(), 31);
    app.on_key(key(KeyCode::F(3)));
    assert_eq!(app.view, View::Favorites);
}

#[test]
fn favorite_alias_and_preview_dialogs() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Char('f')));
    assert!(app.panes[0].rows[0].favorite);
    app.on_key(key(KeyCode::Char('5')));
    assert_eq!(app.panes[0].rows.len(), 1);
    app.on_key(key(KeyCode::Char('1')));
    app.on_key(key(KeyCode::F(2)));
    assert!(matches!(app.dialog, Some(Dialog::Alias { .. })));
    for c in "Nice name".chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
    app.on_key(key(KeyCode::Enter));
    assert!(app.dialog.is_none());
    assert!(render(&mut app, 120, 35).contains("Nice name"));

    app.on_key(key(KeyCode::Char(' ')));
    assert!(matches!(app.dialog, Some(Dialog::Preview { .. })));
    let s = render(&mut app, 120, 35);
    assert!(s.contains("Preview:") && s.contains("codex task") && s.contains("done"), "{s}");
    assert!(!s.contains('\u{1b}'), "escape sequences never reach the buffer");
    app.on_key(key(KeyCode::Esc));
    assert!(app.dialog.is_none());
}

#[test]
fn help_new_session_workspace_dialogs_and_quit() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::F(1)));
    assert!(render(&mut app, 120, 35).contains("Help"));
    app.on_key(key(KeyCode::Esc));
    app.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
    assert!(matches!(app.dialog, Some(Dialog::NewSession { .. })));
    assert!(render(&mut app, 120, 35).contains("New session"));
    app.on_key(key(KeyCode::Tab));
    app.on_key(key(KeyCode::Esc));
    app.on_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
    let s = render(&mut app, 120, 35);
    assert!(s.contains("Workspace selection"), "{s}");
    app.on_key(key(KeyCode::Esc));
    assert!(app.dialog.is_none());
    app.on_key(key(KeyCode::Char('q')));
    assert!(app.quit);
}

#[test]
fn mouse_selects_tabs_and_rows() {
    let (_t, mut app) = setup();
    let _ = render(&mut app, 140, 40);
    let click = |app: &mut App, col: u16, row: u16| {
        app.on_mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: col, row, modifiers: KeyModifiers::NONE })
    };
    let (rect, _) = *app.hits.iter().find(|(_, h)| *h == Hit::Row { pane: 0, index: 3 }).unwrap();
    click(&mut app, rect.x + 2, rect.y);
    assert_eq!(app.panes[0].sel, 3);
    let (rect, _) = *app.hits.iter().find(|(_, h)| *h == Hit::Tab(View::Unified)).unwrap();
    click(&mut app, rect.x + 1, rect.y);
    assert_eq!(app.view, View::Unified);
    app.on_mouse(MouseEvent { kind: MouseEventKind::ScrollDown, column: 5, row: 5, modifiers: KeyModifiers::NONE });
    assert!(app.panes[0].sel >= 3);
}

#[test]
fn missing_directory_opens_resolution_dialog_instead_of_launching() {
    let (t, mut app) = setup();
    fs::remove_dir_all(t.path().join("proj")).unwrap();
    app.on_key(key(KeyCode::Enter));
    assert!(matches!(app.dialog, Some(Dialog::Resolve { .. })));
    let s = render(&mut app, 120, 35);
    assert!(s.contains("no longer exists") && s.contains("Replacement directory"), "{s}");
    app.on_key(key(KeyCode::Esc));
    assert!(app.dialog.is_none());
}
