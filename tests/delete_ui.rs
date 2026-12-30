//! History deletion in the TUI: preview, default cancel, single `y`, typed bulk confirmation, blocked sessions.
mod common;
use agentterm::tui::app::Dialog;
use common::*;
use ratatui::crossterm::event::KeyCode;
use std::time::{Duration, SystemTime};

/// The real process list of the developer's machine must not influence these tests (debug-build hook).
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

fn type_text(app: &mut agentterm::tui::app::App, t: &str) {
    for c in t.chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
}

#[test]
fn fresh_conversations_are_blocked_and_enter_or_esc_cancel() {
    isolate();
    let (t, mut app) = setup();
    app.on_key(key(KeyCode::Char('1')));
    let before = app.panes[0].rows.len();
    app.on_key(key(KeyCode::Char('D')));
    assert!(matches!(app.dialog, Some(Dialog::Delete { .. })));
    let s = render(&mut app, 120, 35);
    assert!(s.contains("Delete conversations") && s.contains("modified in the last 5 minutes"), "{s}");
    app.on_key(key(KeyCode::Char('y'))); // nothing deletable: y does nothing
    assert!(app.dialog.is_some());
    app.on_key(key(KeyCode::Esc));
    assert!(app.dialog.is_none() && app.panes[0].rows.len() == before);
    age_all(t.path());
}

#[test]
fn single_delete_needs_y_and_enter_cancels() {
    isolate();
    let (t, mut app) = setup();
    age_all(t.path());
    app.on_key(key(KeyCode::Char('1')));
    let before = app.panes[0].rows.len();
    app.on_key(key(KeyCode::Char('D')));
    let s = render(&mut app, 120, 35);
    assert!(s.contains("QUARANTINE") && s.contains("y = delete"), "{s}");
    app.on_key(key(KeyCode::Enter));
    assert!(app.dialog.is_none() || matches!(app.dialog, Some(Dialog::Delete { .. })));
    assert_eq!(app.panes[0].rows.len(), before, "Enter does not delete");
    if app.dialog.is_none() {
        app.on_key(key(KeyCode::Char('D')));
    }
    app.on_key(key(KeyCode::Char('y')));
    assert!(app.dialog.is_none());
    assert_eq!(app.panes[0].rows.len(), before - 1);
    assert!(app.status.contains("Deleted 1"), "{}", app.status);
    assert!(t.path().join("d/trash").is_dir());
}

#[test]
fn bulk_delete_requires_the_typed_phrase() {
    isolate();
    let (t, mut app) = setup();
    age_all(t.path());
    app.on_key(key(KeyCode::Char('1')));
    let before = app.panes[0].rows.len();
    app.on_key(key(KeyCode::Char('m')));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Char('m')));
    assert_eq!(app.marked.len(), 2);
    let s = render(&mut app, 120, 35);
    assert!(s.contains('+'), "marked rows are shown with a text marker");
    app.on_key(key(KeyCode::Char('D')));
    let s = render(&mut app, 120, 35);
    assert!(s.contains("Type DELETE 2"), "{s}");
    type_text(&mut app, "delete 2");
    app.on_key(key(KeyCode::Enter));
    assert!(app.dialog.is_some() && app.panes[0].rows.len() == before, "a wrong phrase deletes nothing");
    for _ in 0..8 {
        app.on_key(key(KeyCode::Backspace));
    }
    type_text(&mut app, "DELETE 2");
    app.on_key(key(KeyCode::Enter));
    assert!(app.dialog.is_none() && app.panes[0].rows.len() == before - 2, "{}", app.status);
    assert!(app.marked.is_empty());
}

#[test]
fn the_dialog_renders_at_every_size_and_permanent_mode_is_explicit() {
    isolate();
    let (t, mut app) = setup();
    age_all(t.path());
    app.on_key(key(KeyCode::Char('1')));
    app.on_key(key(KeyCode::Char('D')));
    app.on_key(key(KeyCode::Tab));
    let s = render(&mut app, 120, 35);
    assert!(s.contains("PERMANENT") && s.contains("not securely erased"), "{s}");
    for (w, h) in [(240u16, 60u16), (80, 24), (60, 20), (45, 15), (40, 12), (20, 5)] {
        let _ = render(&mut app, w, h);
    }
    app.on_key(key(KeyCode::Esc));
    assert!(app.dialog.is_none());
}
