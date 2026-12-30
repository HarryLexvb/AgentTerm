//! Theme selection, persistence, color-depth fallback and non-color state cues, on a headless backend.
mod common;
use agentterm::config::Config;
use agentterm::tui::app::{App, Dialog, Hit, View};
use agentterm::tui::theme::{ColorMode, ThemeId};
use common::{key, render_buffer, row_text, setup, setup_cfg};
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::style::{Color, Modifier};

fn colors_in(buf: &Buffer) -> (usize, usize, usize, usize) {
    let (mut rgb, mut indexed, mut named, mut reset) = (0, 0, 0, 0);
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            let c = &buf[(x, y)];
            for col in [c.fg, c.bg] {
                match col {
                    Color::Rgb(..) => rgb += 1,
                    Color::Indexed(_) => indexed += 1,
                    Color::Reset => reset += 1,
                    _ => named += 1,
                }
            }
        }
    }
    (rgb, indexed, named, reset)
}

fn find(buf: &Buffer, needle: &str) -> Option<(u16, u16)> {
    (0..buf.area.height).find_map(|y| row_text(buf, y).find(needle).map(|i| (row_text(buf, y)[..i].chars().count() as u16, y)))
}

fn click(app: &mut App, col: u16, row: u16) {
    app.on_mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: col, row, modifiers: KeyModifiers::NONE });
}

#[test]
fn default_theme_is_agentterm_dark_in_truecolor_with_the_documented_palette() {
    let (_t, mut app) = setup_cfg(|c| c.ui.color_mode = "truecolor".into());
    assert_eq!(app.theme.id, ThemeId::AgentTermDark);
    let buf = render_buffer(&mut app, 140, 40);
    let p = ThemeId::AgentTermDark.palette();
    // Page background fills otherwise-empty cells; panels use the surface color.
    assert_eq!(buf[(0, 0)].bg, Color::Rgb(p.surface_alt.0, p.surface_alt.1, p.surface_alt.2), "header bar");
    let (rgb, _, _, _) = colors_in(&buf);
    assert!(rgb > 1000, "truecolor output uses RGB");
    assert_eq!(p.codex, (56, 189, 248));
    assert_eq!(p.claude, (251, 146, 60));
    assert_eq!(p.border_focused, (167, 139, 250));
}

#[test]
fn every_builtin_theme_renders_with_its_own_colors_and_distinct_agents() {
    for id in ThemeId::ALL {
        let (_t, mut app) = setup_cfg(|c| {
            c.ui.theme = id.slug().into();
            c.ui.color_mode = "truecolor".into();
        });
        assert_eq!(app.theme.id, id);
        app.on_key(key(KeyCode::Char('3')));
        app.on_key(key(KeyCode::Down));
        let buf = render_buffer(&mut app, 120, 35);
        let p = id.palette();
        assert_eq!(buf[(0, 0)].bg, Color::Rgb(p.surface_alt.0, p.surface_alt.1, p.surface_alt.2), "{id:?}");
        let (cx, cy) = find(&buf, "CX ").expect("Codex tag");
        assert_eq!(buf[(cx, cy)].fg, Color::Rgb(p.codex.0, p.codex.1, p.codex.2), "{id:?} codex tag color");
        let (kx, ky) = find(&buf, "CC ").expect("Claude tag");
        assert_eq!(buf[(kx, ky)].fg, Color::Rgb(p.claude.0, p.claude.1, p.claude.2), "{id:?} claude tag color");
        assert_ne!(buf[(cx, cy)].fg, buf[(kx, ky)].fg);
        // The selected row is visibly different from a normal row.
        let sel_y = (0..35).find(|y| row_text(&buf, *y).contains("▶  ")).unwrap();
        let normal_y = sel_y + 1;
        assert_ne!(buf[(10, sel_y)].bg, buf[(10, normal_y)].bg, "{id:?}: selected row background differs");
    }
}

#[test]
fn color_modes_change_the_color_depth_actually_emitted() {
    for (mode, check) in [("truecolor", 0), ("ansi256", 1), ("ansi16", 2), ("none", 3)] {
        let (_t, mut app) = setup_cfg(|c| c.ui.color_mode = mode.into());
        let buf = render_buffer(&mut app, 120, 35);
        let (rgb, indexed, named, _reset) = colors_in(&buf);
        match check {
            0 => assert!(rgb > 0 && indexed == 0),
            1 => assert!(indexed > 0 && rgb == 0, "ansi256: rgb={rgb} indexed={indexed}"),
            2 => assert!(named > 0 && rgb == 0 && indexed == 0, "ansi16: rgb={rgb} indexed={indexed} named={named}"),
            _ => assert!(rgb == 0 && indexed == 0 && named == 0, "none: no color at all (rgb={rgb} idx={indexed} named={named})"),
        }
    }
}

#[test]
fn monochrome_keeps_selection_focus_tabs_and_states_distinguishable() {
    let (_t, mut app) = setup_cfg(|c| c.ui.color_mode = "none".into());
    let buf = render_buffer(&mut app, 120, 35);
    let (rgb, indexed, named, _) = colors_in(&buf);
    assert_eq!((rgb, indexed, named), (0, 0, 0));
    // Selected row: reverse video.
    let sel_y = (0..35).find(|y| row_text(&buf, *y).contains("▶  ")).unwrap();
    assert!(buf[(8, sel_y)].modifier.contains(Modifier::REVERSED), "selected row uses reverse video");
    // Active tab: reverse video; inactive tab: not.
    let (ax, ay) = find(&buf, "History").unwrap();
    assert!(buf[(ax + 1, ay)].modifier.contains(Modifier::REVERSED));
    let (bx, by) = find(&buf, "Projects").unwrap();
    assert!(!buf[(bx + 1, by)].modifier.contains(Modifier::REVERSED));
    // Focused pane has a heavy border and a marker glyph; the unfocused one does not.
    let text = (0..35).map(|y| row_text(&buf, y)).collect::<Vec<_>>().join("\n");
    assert!(text.contains("┏") && text.contains("▶ CODEX"), "focus shown with glyphs, not color");
    // Agents are told apart by text in the unified view.
    app.on_key(key(KeyCode::Char('3')));
    app.on_key(key(KeyCode::Down));
    let text = common::render(&mut app, 120, 35);
    assert!(text.contains("CX ") && text.contains("CC "));
    // Errors carry a textual marker.
    app.error("disk on fire");
    assert!(common::render(&mut app, 120, 35).contains("! disk on fire"));
    // Favorites show a glyph.
    app.on_key(key(KeyCode::Char('f')));
    assert!(common::render(&mut app, 120, 35).contains('★'));
}

#[test]
fn ascii_mode_drops_unicode_symbols() {
    let (_t, mut app) = setup_cfg(|c| c.ui.show_icons = false);
    app.on_key(key(KeyCode::Char('f')));
    let s = common::render(&mut app, 120, 35);
    assert!(!s.contains('★') && !s.contains('▶'), "{s}");
    assert!(s.contains("> ") && s.contains('*'), "ascii markers for selection and favorite");
}

#[test]
fn theme_dialog_previews_live_and_cancel_restores_without_touching_config() {
    let (t, mut app) = setup_cfg(|c| c.ui.color_mode = "truecolor".into());
    assert!(!t.path().join("c.toml").exists());
    app.on_key(key(KeyCode::F(6)));
    assert!(matches!(app.dialog, Some(Dialog::Theme { sel: 0, .. })));
    let s = common::render(&mut app, 100, 30);
    for id in ThemeId::ALL {
        assert!(s.contains(id.label()), "{s}");
    }
    assert!(s.contains("(current)"));
    app.on_key(key(KeyCode::Down));
    assert_eq!(app.theme.id, ThemeId::Midnight, "highlight previews immediately");
    app.on_key(key(KeyCode::Down));
    assert_eq!(app.theme.id, ThemeId::Dracula);
    let buf = render_buffer(&mut app, 100, 30);
    let p = ThemeId::Dracula.palette();
    assert_eq!(
        buf[(0, 0)].bg,
        Color::Rgb(p.surface_alt.0, p.surface_alt.1, p.surface_alt.2),
        "background renders with the previewed theme"
    );
    app.on_key(key(KeyCode::Esc));
    assert!(app.dialog.is_none());
    assert_eq!(app.theme.id, ThemeId::AgentTermDark, "cancel restores the original theme");
    assert!(!t.path().join("c.toml").exists(), "cancel writes nothing");
}

#[test]
fn choosing_a_theme_persists_it_and_keeps_every_other_setting() {
    let (t, mut app) = setup();
    let cfg_path = t.path().join("c.toml");
    std::fs::write(&cfg_path, "# my notes\nmetadata_only = true\n\n[ui]\nshow_icons = false\n\n[profiles.work]\nagent = \"claude\"\n")
        .unwrap();
    app.on_key(key(KeyCode::Char('t')));
    app.on_key(key(KeyCode::Char('4')));
    assert_eq!(app.theme.id, ThemeId::Nord);
    app.on_key(key(KeyCode::Enter));
    assert!(app.dialog.is_none());
    assert!(!app.status_is_error, "{}", app.status);
    let saved = std::fs::read_to_string(&cfg_path).unwrap();
    assert_eq!(
        saved,
        "# my notes\nmetadata_only = true\n\n[ui]\nshow_icons = false\ntheme = \"nord\"\n\n[profiles.work]\nagent = \"claude\"\n"
    );
    // Restart: loading the file yields the same theme.
    let cfg = Config::load(&cfg_path).unwrap();
    assert!(cfg.metadata_only && cfg.profiles.contains_key("work") && !cfg.ui.show_icons);
    let (_t2, app2) = setup_cfg(|c| c.ui = cfg.ui.clone());
    assert_eq!(app2.theme.id, ThemeId::Nord);
    assert!(!app2.theme.icons);
}

#[test]
fn saving_into_a_missing_config_creates_a_minimal_file() {
    let (t, mut app) = setup();
    app.on_key(key(KeyCode::F(6)));
    app.on_key(key(KeyCode::Char('5')));
    app.on_key(key(KeyCode::Enter));
    assert_eq!(std::fs::read_to_string(t.path().join("c.toml")).unwrap(), "[ui]\ntheme = \"light\"\n");
    assert_eq!(Config::load(&t.path().join("c.toml")).unwrap().ui.theme, "light");
}

#[test]
fn invalid_config_is_never_overwritten() {
    let (t, mut app) = setup();
    let cfg_path = t.path().join("c.toml");
    std::fs::write(&cfg_path, "this is = = not toml\n").unwrap();
    app.on_key(key(KeyCode::F(6)));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Enter));
    assert_eq!(std::fs::read_to_string(&cfg_path).unwrap(), "this is = = not toml\n", "file untouched");
    assert!(app.status_is_error && app.status.contains("session only"), "{}", app.status);
    assert_eq!(app.theme.id, ThemeId::Midnight, "still applied for this run");
}

#[test]
fn unknown_theme_in_config_falls_back_with_a_visible_warning() {
    let (_t, app) = setup_cfg(|c| {
        c.ui.theme = "solarized".into();
        c.ui.color_mode = "psychedelic".into();
    });
    assert_eq!(app.theme.id, ThemeId::AgentTermDark);
    assert!(app.status_is_error && app.status.contains("solarized") && app.status.contains("psychedelic"), "{}", app.status);
    assert_ne!(app.theme.mode, ColorMode::Auto, "mode is always resolved");
}

#[test]
fn theme_dialog_is_mouse_operable_and_dismissible() {
    let (_t, mut app) = setup_cfg(|c| c.ui.color_mode = "truecolor".into());
    app.on_key(key(KeyCode::F(6)));
    let _ = render_buffer(&mut app, 100, 30);
    let (r, _) = *app.hits.iter().find(|(_, h)| *h == Hit::ThemeItem(3)).unwrap();
    click(&mut app, r.x + 3, r.y);
    assert_eq!(app.theme.id, ThemeId::Nord, "click previews");
    assert!(matches!(app.dialog, Some(Dialog::Theme { sel: 3, .. })));
    click(&mut app, 0, 0);
    assert!(app.dialog.is_none(), "outside click cancels");
    assert_eq!(app.theme.id, ThemeId::AgentTermDark, "and restores the original theme");

    app.on_key(key(KeyCode::F(6)));
    let _ = render_buffer(&mut app, 100, 30);
    let (r, _) = *app.hits.iter().find(|(_, h)| *h == Hit::ThemeItem(1)).unwrap();
    click(&mut app, r.x + 3, r.y);
    click(&mut app, r.x + 3, r.y);
    assert!(app.dialog.is_none(), "double-click applies");
    assert_eq!(app.theme.id, ThemeId::Midnight);
}

#[test]
fn theme_button_in_the_details_panel_opens_the_dialog() {
    let (_t, mut app) = setup();
    let _ = render_buffer(&mut app, 160, 40);
    let (r, _) = *app.hits.iter().find(|(_, h)| *h == Hit::Action(agentterm::tui::app::Action::Theme)).unwrap();
    click(&mut app, r.x + 2, r.y);
    assert!(matches!(app.dialog, Some(Dialog::Theme { .. })));
}

#[test]
fn theme_dialog_fits_tiny_viewports() {
    let (_t, mut app) = setup();
    for (w, h) in [(50, 14), (45, 12), (40, 9), (100, 8), (200, 60)] {
        app.on_key(key(KeyCode::F(6)));
        let _ = render_buffer(&mut app, w, h);
        for (r, hit) in &app.hits {
            assert!(r.x + r.width <= w && r.y + r.height <= h, "{w}x{h}: {hit:?} {r:?}");
        }
        app.on_key(key(KeyCode::Esc));
    }
    app.set_view(View::Unified);
}
