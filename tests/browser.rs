//! Directory browser dialog: keyboard, mouse, async listings, errors, and reuse from other dialogs.
mod common;
use agentterm::tui::app::{BrowseMode, Dialog, Hit};
use common::*;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use std::path::Path;

fn typed(app: &mut agentterm::tui::app::App, s: &str) {
    for c in s.chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
}

fn ctrl(app: &mut agentterm::tui::app::App, c: char) {
    app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
}

fn names(app: &agentterm::tui::app::App) -> Vec<String> {
    match &app.dialog {
        Some(Dialog::DirBrowser(b)) => b.rows.iter().map(|e| e.name.clone()).collect(),
        _ => panic!("browser not open"),
    }
}

fn open_from_new_session(root: &Path) -> (agentterm::tui::app::App, std::sync::mpsc::Receiver<agentterm::tui::app::Msg>) {
    let (t, mut app, rx) = setup_rx(|_| {});
    std::mem::forget(t); // keep the fixture alive; the OS temp cleaner removes it
    for d in ["alpha", "beta", "gamma/inner", ".dot"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    std::fs::write(root.join("file.txt"), "x").unwrap();
    app.on_key(key(KeyCode::Char('n')));
    // Replace the directory text with the fixture root, then browse.
    for _ in 0..400 {
        app.on_key(key(KeyCode::Backspace));
    }
    typed(&mut app, &root.to_string_lossy());
    app.on_key(key(KeyCode::F(3)));
    assert!(matches!(app.dialog, Some(Dialog::DirBrowser(_))), "F3 opens the browser from the new-session dialog");
    pump(&mut app, &rx, |a| matches!(&a.dialog, Some(Dialog::DirBrowser(b)) if !b.loading));
    (app, rx)
}

#[test]
fn browser_lists_directories_filters_navigates_and_confirms_back_into_the_dialog() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, rx) = open_from_new_session(tmp.path());
    assert_eq!(names(&app), ["Select this folder", "..", "alpha", "beta", "gamma"], "directories only, hidden ones excluded");
    // Filter.
    typed(&mut app, "ga");
    pump(&mut app, &rx, |a| names(a).len() == 3);
    assert_eq!(names(&app)[2], "gamma");
    // Enter gamma (row 2), then its inner folder, then select it.
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Enter));
    pump(&mut app, &rx, |a| names(a).contains(&"inner".to_string()));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Enter)); // enter "inner"
    pump(&mut app, &rx, |a| matches!(&a.dialog, Some(Dialog::DirBrowser(b)) if !b.loading && b.rows.len() == 2));
    app.on_key(key(KeyCode::Home));
    app.on_key(key(KeyCode::Enter)); // "Select this folder"
    match &app.dialog {
        Some(Dialog::NewSession { dir, .. }) => assert!(Path::new(dir).ends_with("gamma/inner") || dir.ends_with("inner"), "{dir}"),
        _ => panic!("selection returns to the new-session dialog with the chosen directory"),
    }
}

#[test]
fn escape_cancels_hidden_toggle_and_parent_navigation_work() {
    let tmp = tempfile::tempdir().unwrap();
    // A dedicated parent keeps the "up" listing small (the system temp directory can hold thousands of folders).
    let root = tmp.path().join("pp").join("rootdir");
    std::fs::create_dir_all(&root).unwrap();
    let (mut app, rx) = open_from_new_session(&root);
    ctrl(&mut app, 't');
    pump(&mut app, &rx, |a| names(a).contains(&".dot".to_string()));
    ctrl(&mut app, 't');
    pump(&mut app, &rx, |a| !names(a).contains(&".dot".to_string()));
    app.on_key(key(KeyCode::Left)); // up
    pump(&mut app, &rx, |a| names(a).contains(&"rootdir".to_string()));
    app.on_key(key(KeyCode::Esc));
    match &app.dialog {
        Some(Dialog::NewSession { dir, .. }) => assert_eq!(Path::new(dir), root.as_path(), "cancel keeps the original directory text"),
        _ => panic!("Esc returns to the new-session dialog"),
    }
}

#[test]
fn bad_paths_report_errors_and_never_select_a_different_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, rx) = open_from_new_session(tmp.path());
    app.on_key(key(KeyCode::Tab)); // path input
    for _ in 0..400 {
        app.on_key(key(KeyCode::Backspace));
    }
    typed(&mut app, &tmp.path().join("does-not-exist").to_string_lossy());
    app.on_key(key(KeyCode::Enter));
    let s = render(&mut app, 120, 35);
    assert!(s.contains("not an accessible directory"), "{s}");
    match &app.dialog {
        Some(Dialog::DirBrowser(b)) => assert_eq!(b.cursor.path.as_deref(), Some(tmp.path()), "still in the previous directory"),
        _ => panic!(),
    }
    // A valid typed path navigates.
    for _ in 0..400 {
        app.on_key(key(KeyCode::Backspace));
    }
    typed(&mut app, &tmp.path().join("beta").to_string_lossy());
    app.on_key(key(KeyCode::Enter));
    pump(
        &mut app,
        &rx,
        |a| matches!(&a.dialog, Some(Dialog::DirBrowser(b)) if !b.loading && b.cursor.path.as_deref() == Some(tmp.path().join("beta").as_path())),
    );
}

#[test]
fn drives_and_recent_modes_and_rendering_at_every_size() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, rx) = open_from_new_session(tmp.path());
    for (w, h) in [(200, 60), (120, 35), (80, 24), (60, 16), (50, 14), (40, 12), (30, 8), (20, 5)] {
        assert!(!render(&mut app, w, h).is_empty());
    }
    ctrl(&mut app, 'd');
    assert!(matches!(&app.dialog, Some(Dialog::DirBrowser(b)) if b.mode == BrowseMode::Drives && !b.rows.is_empty()));
    assert!(render(&mut app, 120, 35).contains("Drives"));
    ctrl(&mut app, 'r');
    assert!(matches!(&app.dialog, Some(Dialog::DirBrowser(b)) if b.mode == BrowseMode::Recent));
    assert!(render(&mut app, 120, 35).contains("Recent directories"));
    let _ = &rx;
}

#[test]
fn browser_rows_are_clickable_and_double_click_opens() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, rx) = open_from_new_session(tmp.path());
    render(&mut app, 120, 35);
    let rect = app.hits.iter().find(|(_, h)| *h == Hit::Pick(2)).map(|(r, _)| *r).expect("row hitbox");
    let click = |app: &mut agentterm::tui::app::App| {
        app.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x + 3,
            row: rect.y,
            modifiers: KeyModifiers::NONE,
        })
    };
    click(&mut app);
    assert!(matches!(&app.dialog, Some(Dialog::DirBrowser(b)) if b.sel == 2));
    render(&mut app, 120, 35);
    click(&mut app);
    pump(
        &mut app,
        &rx,
        |a| matches!(&a.dialog, Some(Dialog::DirBrowser(b)) if !b.loading && b.cursor.path.as_deref() == Some(tmp.path().join("alpha").as_path())),
    );
}

#[test]
fn workspace_editor_can_browse_for_a_slot_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let (t, mut app, rx) = setup_rx(|_| {});
    std::fs::create_dir_all(tmp.path().join("target-dir")).unwrap();
    app.on_key(key(KeyCode::Char('7')));
    app.on_key(key(KeyCode::Char('n')));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Down)); // Codex slot
    app.on_key(key(KeyCode::Char('b')));
    assert!(matches!(app.dialog, Some(Dialog::DirBrowser(_))));
    app.on_key(key(KeyCode::Tab));
    for _ in 0..400 {
        app.on_key(key(KeyCode::Backspace));
    }
    typed(&mut app, &tmp.path().join("target-dir").to_string_lossy());
    app.on_key(key(KeyCode::Enter));
    pump(&mut app, &rx, |a| matches!(&a.dialog, Some(Dialog::DirBrowser(b)) if !b.loading && b.rows.len() >= 2));
    app.on_key(key(KeyCode::Home));
    app.on_key(key(KeyCode::Enter));
    match &app.dialog {
        Some(Dialog::WsEdit { ws, row, .. }) => {
            assert_eq!(*row, 2);
            assert!(Path::new(&ws.entries[0].dir).ends_with("target-dir"));
        }
        _ => panic!("returns to the workspace editor"),
    }
    drop(t);
}
