//! Workspace slot session picker: keyboard, mouse, search, every layout size.
mod common;
use agentterm::tui::app::{Dialog, Hit, View};
use common::*;
use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

fn open_picker(app: &mut agentterm::tui::app::App) {
    app.on_key(key(KeyCode::Char('7')));
    app.on_key(key(KeyCode::Char('n')));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Down)); // Codex slot row
    app.on_key(key(KeyCode::Enter));
    assert!(matches!(app.dialog, Some(Dialog::WsPick(_))), "Enter on a slot opens the picker");
}

fn typed(app: &mut agentterm::tui::app::App, s: &str) {
    for c in s.chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
}

#[test]
fn picker_renders_without_panic_at_every_size_and_shows_session_columns() {
    let (_t, mut app) = setup();
    open_picker(&mut app);
    for (w, h) in [(200, 60), (120, 35), (100, 30), (80, 24), (60, 16), (50, 14), (40, 12), (30, 8), (20, 5)] {
        let s = render(&mut app, w, h);
        assert!(!s.is_empty());
        if w >= 80 {
            assert!(s.contains("Pick Codex session") && s.contains("resumable") && s.contains("codex task"), "{w}x{h}\n{s}");
        }
    }
    let s = render(&mut app, 120, 35);
    assert!(s.contains("You") || s.contains("Assistant"), "selected session preview is shown\n{s}");
    assert!(!s.contains('\u{1b}'), "preview text is sanitized");
}

#[test]
fn picker_search_selects_and_esc_returns_to_editor_unchanged() {
    let (_t, mut app) = setup();
    open_picker(&mut app);
    typed(&mut app, "zzz-no-such");
    let s = render(&mut app, 120, 35);
    assert!(s.contains("0 match") && s.contains("No sessions match"), "{s}");
    app.on_key(key(KeyCode::Enter));
    assert!(matches!(app.dialog, Some(Dialog::WsPick(_))), "choosing from an empty list never substitutes a session");
    for _ in 0..11 {
        app.on_key(key(KeyCode::Backspace));
    }
    typed(&mut app, "task 7");
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Esc));
    match &app.dialog {
        Some(Dialog::WsEdit { ws, row, .. }) => {
            assert_eq!(*row, 2);
            assert!(ws.entries[0].session.is_none(), "Esc leaves the entry as it was");
        }
        _ => panic!("Esc returns to the editor"),
    }
    app.on_key(key(KeyCode::Enter));
    typed(&mut app, "task 7");
    app.on_key(key(KeyCode::Enter));
    match &app.dialog {
        Some(Dialog::WsEdit { ws, .. }) => {
            let s = ws.entries[0].session.clone().expect("a session was chosen");
            assert!(s.starts_with("00000000-0000-4000-8000-"), "{s}");
        }
        _ => panic!("choosing returns to the editor"),
    }
    let s = render(&mut app, 120, 35);
    assert!(s.contains("resume 00000000"), "{s}");
}

#[test]
fn picker_rows_are_clickable_and_double_click_chooses() {
    let (_t, mut app) = setup();
    open_picker(&mut app);
    render(&mut app, 120, 35);
    let rect = app.hits.iter().find(|(_, h)| *h == Hit::Pick(2)).map(|(r, _)| *r).expect("row 2 has a hitbox");
    let click = |app: &mut agentterm::tui::app::App| {
        app.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x + 3,
            row: rect.y,
            modifiers: KeyModifiers::NONE,
        })
    };
    click(&mut app);
    assert!(matches!(&app.dialog, Some(Dialog::WsPick(p)) if p.sel == 2), "single click selects");
    render(&mut app, 120, 35);
    click(&mut app);
    assert!(matches!(app.dialog, Some(Dialog::WsEdit { .. })), "double click chooses");
    assert_eq!(app.view, View::Workspaces);
}

#[test]
fn editor_d_edits_directory_and_shift_l_saves_the_workspace() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Char('7')));
    app.on_key(key(KeyCode::Char('n')));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Char('d')));
    typed(&mut app, "x");
    app.on_key(key(KeyCode::Enter)); // stop editing
    assert!(matches!(app.dialog, Some(Dialog::WsEdit { editing: false, .. })));
    app.on_key(key(KeyCode::Char('L')));
    assert_eq!(app.workspaces.items.len(), 1, "save and launch saves first");
    assert!(app.dialog.is_none() || matches!(app.dialog, Some(Dialog::WsEdit { .. }) | Some(Dialog::ActiveWarn { .. })));
}
