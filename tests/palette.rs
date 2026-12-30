//! Command palette (typed actions only), settings dialog and export dialog.
mod common;
use agentterm::tui::app::{App, Dialog, Hit, PaletteAction, View, palette_items};
use common::*;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn type_text(app: &mut App, s: &str) {
    for c in s.chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
}

#[test]
fn ctrl_p_opens_the_palette_and_filters_by_every_word() {
    let (_t, mut app) = setup();
    app.on_key(ctrl('p'));
    assert!(matches!(app.dialog, Some(Dialog::Palette { .. })));
    let s = render(&mut app, 120, 35);
    assert!(s.contains("Command palette") && s.contains("Go to Dashboard") && s.contains("Open settings"), "{s}");
    type_text(&mut app, "go dash");
    assert_eq!(palette_items("go dash"), vec![PaletteAction::Go(View::Dashboard)]);
    app.on_key(key(KeyCode::Enter));
    assert!(app.dialog.is_none());
    assert_eq!(app.view, View::Dashboard);
    // Plain `p` is still the profiles key, not the palette.
    app.on_key(key(KeyCode::Char('2')));
    app.on_key(key(KeyCode::Char('p')));
    assert!(!matches!(app.dialog, Some(Dialog::Palette { .. })));
}

#[test]
fn palette_offers_only_typed_actions_and_no_shell() {
    for a in agentterm::tui::app::palette_items("") {
        let l = a.label().to_lowercase();
        assert!(!l.contains("shell") && !l.contains("command line") && !l.contains("run "), "{l}");
    }
    assert!(palette_items("zzzzqq").is_empty());
}

#[test]
fn palette_actions_dispatch() {
    let (_t, mut app) = setup();
    app.run_palette_action(PaletteAction::Go(View::Favorites));
    assert_eq!(app.view, View::Favorites);
    app.run_palette_action(PaletteAction::NewSession);
    assert!(matches!(app.dialog, Some(Dialog::NewSession { .. })));
    app.dialog = None;
    app.run_palette_action(PaletteAction::SelectTheme);
    assert!(matches!(app.dialog, Some(Dialog::Theme { .. })));
    app.dialog = None;
    app.run_palette_action(PaletteAction::Settings);
    assert!(matches!(app.dialog, Some(Dialog::Settings { .. })));
    app.dialog = None;
    app.run_palette_action(PaletteAction::Diagnostics);
    assert!(matches!(&app.dialog, Some(Dialog::Info { title, .. }) if title == "Diagnostics"));
    app.dialog = None;
    app.run_palette_action(PaletteAction::SearchHistory);
    assert!(app.searching);
    app.searching = false;
    app.run_palette_action(PaletteAction::Help);
    assert!(matches!(app.dialog, Some(Dialog::Help { .. })));
    app.dialog = None;
    app.run_palette_action(PaletteAction::Quit);
    assert!(app.quit);
}

#[test]
fn palette_works_with_mouse_and_at_small_sizes() {
    let (_t, mut app) = setup();
    app.on_key(ctrl('p'));
    for (w, h) in [(200, 60), (120, 35), (80, 24), (60, 16), (40, 12), (30, 8)] {
        assert!(!render(&mut app, w, h).is_empty(), "{w}x{h}");
    }
    render(&mut app, 120, 35);
    let rect = app.hits.iter().find(|(_, h)| *h == Hit::Pick(0)).map(|(r, _)| *r).expect("first row hitbox");
    let click = |app: &mut App| {
        app.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x + 3,
            row: rect.y,
            modifiers: KeyModifiers::NONE,
        })
    };
    click(&mut app);
    assert!(matches!(app.dialog, Some(Dialog::Palette { .. })), "single click only selects");
    click(&mut app);
    assert_eq!(app.view, View::Dashboard, "double click runs the first action");
}

#[test]
fn resize_keeps_the_palette_query_and_selection() {
    let (_t, mut app) = setup();
    app.on_key(ctrl('p'));
    type_text(&mut app, "go");
    app.on_key(key(KeyCode::Down));
    render(&mut app, 120, 35);
    render(&mut app, 40, 12);
    render(&mut app, 120, 35);
    match &app.dialog {
        Some(Dialog::Palette { query, sel }) => assert_eq!((query.as_str(), *sel), ("go", 1)),
        _ => panic!("palette lost"),
    }
}

#[test]
fn settings_save_validate_and_report_restart_requirements() {
    let (_t, mut app) = setup();
    std::fs::write(&app.paths.config_file, "# my comment\n[ui]\ntheme = \"nord\"\n").unwrap();
    app.run_palette_action(PaletteAction::Settings);
    let s = render(&mut app, 120, 35);
    assert!(s.contains("Settings") && s.contains("Launch destination") && s.contains("[restart]"), "{s}");
    // Row 6 = launch destination: Right cycles tab -> window and saves immediately.
    for _ in 0..6 {
        app.on_key(key(KeyCode::Down));
    }
    app.on_key(key(KeyCode::Right));
    assert_eq!(app.cfg.terminal.destination, "window");
    let saved = std::fs::read_to_string(&app.paths.config_file).unwrap();
    assert!(saved.contains("# my comment") && saved.contains("theme = \"nord\"") && saved.contains("destination = \"window\""), "{saved}");
    // Row 8 = pane order... go to split percent (row 9) and type an invalid value, then a valid one.
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Enter)); // edit
    app.on_key(ctrl('u'));
    type_text(&mut app, "5");
    app.on_key(key(KeyCode::Enter));
    let s = render(&mut app, 120, 35);
    assert!(s.contains("Not saved"), "{s}");
    assert_eq!(app.cfg.terminal.split_percent, 50);
    app.on_key(key(KeyCode::Enter));
    app.on_key(ctrl('u'));
    type_text(&mut app, "65");
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.cfg.terminal.split_percent, 65);
    // A restart-required setting says so.
    app.on_key(key(KeyCode::Home));
    app.on_key(key(KeyCode::Right));
    let s = render(&mut app, 120, 35);
    assert!(s.contains("Restart AgentTerm"), "{s}");
    assert_eq!(app.cfg.ui.startup_view, "dashboard");
}

#[test]
fn settings_never_overwrite_an_invalid_config() {
    let (_t, mut app) = setup();
    std::fs::write(&app.paths.config_file, "this = is [not valid").unwrap();
    app.run_palette_action(PaletteAction::Settings);
    let s = render(&mut app, 120, 35);
    assert!(s.contains("errors"), "{s}");
    app.on_key(key(KeyCode::Right));
    assert_eq!(std::fs::read_to_string(&app.paths.config_file).unwrap(), "this = is [not valid");
    assert!(render(&mut app, 120, 35).contains("Not saved"));
}

#[test]
fn export_dialog_requires_a_new_destination_and_writes_visible_messages_only() {
    let (t, mut app) = setup();
    app.on_key(key(KeyCode::Char('1'))); // Codex view
    app.run_palette_action(PaletteAction::ExportConversation);
    assert!(matches!(app.dialog, Some(Dialog::Export(_))));
    let s = render(&mut app, 120, 35);
    assert!(s.contains("private") || s.contains("secrets"), "confidentiality warning shown\n{s}");
    // Empty destination is refused.
    app.on_key(key(KeyCode::Enter));
    assert!(matches!(app.dialog, Some(Dialog::Export(_))));
    assert!(render(&mut app, 120, 35).contains("destination"));
    let out = t.path().join("out.md");
    type_text(&mut app, &out.to_string_lossy());
    app.on_key(key(KeyCode::Enter));
    assert!(app.dialog.is_none(), "{}", app.status);
    let md = std::fs::read_to_string(&out).unwrap();
    assert!(md.contains("codex task") && md.contains("done "), "{md}");
    assert!(!md.contains('\u{1b}'), "control sequences are stripped");
    // A second export to the same path is refused and leaves the file alone.
    app.run_palette_action(PaletteAction::ExportConversation);
    type_text(&mut app, &out.to_string_lossy());
    app.on_key(key(KeyCode::Enter));
    assert!(matches!(app.dialog, Some(Dialog::Export(_))));
    assert!(render(&mut app, 120, 35).contains("already exists"));
    assert_eq!(std::fs::read_to_string(&out).unwrap(), md);
}

#[test]
fn export_is_refused_in_metadata_only_mode() {
    let (_t, mut app) = setup_cfg(|c| c.metadata_only = true);
    app.run_palette_action(PaletteAction::ExportConversation);
    assert!(app.dialog.is_none());
    assert!(app.status.contains("metadata_only"), "{}", app.status);
}

#[test]
fn new_dialogs_render_at_every_size_and_survive_resize_without_losing_input() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Char('1')));
    let sizes = [(200, 60), (120, 35), (80, 24), (60, 16), (40, 12), (30, 8), (20, 5)];
    app.run_palette_action(PaletteAction::Settings);
    for (w, h) in sizes {
        assert!(!render(&mut app, w, h).is_empty(), "settings {w}x{h}");
    }
    app.dialog = None;
    app.run_palette_action(PaletteAction::ExportConversation);
    type_text(&mut app, "abc");
    for (w, h) in sizes {
        assert!(!render(&mut app, w, h).is_empty(), "export {w}x{h}");
    }
    match &app.dialog {
        Some(Dialog::Export(d)) => assert_eq!(d.dest, "abc", "typed destination survives resizing"),
        _ => panic!("export dialog lost"),
    }
    app.dialog = None;
    app.on_key(key(KeyCode::Char('4')));
    app.on_key(key(KeyCode::Char('a')));
    for (w, h) in sizes {
        assert!(!render(&mut app, w, h).is_empty(), "project alias {w}x{h}");
    }
}
