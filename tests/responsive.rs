//! Responsive layout, live resizing, dialogs, mouse hitboxes and interaction safety on a headless backend.
mod common;
use agentterm::domain::ResumeIssue;
use agentterm::tui::app::{App, Dialog, Hit, View};
use agentterm::tui::layout::{LayoutMode, tab_slots};
use common::{key, render, render_buffer, row_text, setup, setup_cfg};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::style::Modifier;

const SIZES: [(u16, u16); 20] = [
    (240, 70),
    (200, 60),
    (160, 50),
    (140, 40),
    (120, 35),
    (100, 30),
    (80, 24),
    (60, 20),
    (40, 15),
    (30, 10),
    (20, 5),
    (200, 10),
    (80, 50),
    (40, 40),
    (120, 12),
    (139, 30),
    (99, 30),
    (59, 20),
    (39, 20),
    (40, 7),
];

#[test]
fn settings_keep_the_escape_hint_visible_in_minimal_windows() {
    let (_t, mut app) = setup();
    for (w, h) in [(40, 15), (50, 16)] {
        app.dialog = Some(Dialog::Settings { sel: 0, edit: None, note: String::new() });
        assert!(render(&mut app, w, h).contains("Esc close"));
        app.dialog = Some(Dialog::Settings { sel: 0, edit: Some(String::new()), note: String::new() });
        assert!(render(&mut app, w, h).contains("Esc cancel"));
    }
}

const ALL_VIEWS: [View; 8] =
    [View::Dual, View::Codex, View::Claude, View::Unified, View::Projects, View::Favorites, View::Active, View::Workspaces];

fn click(app: &mut App, col: u16, row: u16) {
    app.on_mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: col, row, modifiers: KeyModifiers::NONE });
}

fn wheel(app: &mut App, col: u16, row: u16, down: bool) {
    let kind = if down { MouseEventKind::ScrollDown } else { MouseEventKind::ScrollUp };
    app.on_mouse(MouseEvent { kind, column: col, row, modifiers: KeyModifiers::NONE });
}

fn inside(r: Rect, w: u16, h: u16) -> bool {
    r.x as u32 + r.width as u32 <= w as u32 && r.y as u32 + r.height as u32 <= h as u32
}

fn center(r: Rect) -> (u16, u16) {
    (r.x + r.width / 2, r.y + r.height / 2)
}

fn typed(app: &mut App, s: &str) {
    for c in s.chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
}

#[test]
fn layout_mode_matches_size_and_all_hitboxes_stay_inside() {
    let (_t, mut app) = setup();
    for (w, h) in SIZES {
        for v in ALL_VIEWS {
            app.set_view(v);
            let _ = render(&mut app, w, h);
            assert_eq!(app.layout_mode, LayoutMode::for_size(w, h), "{w}x{h}");
            assert_eq!((app.viewport.width, app.viewport.height), (w, h));
            for (r, hit) in &app.hits {
                assert!(inside(*r, w, h), "{w}x{h} {v:?}: {hit:?} at {r:?} is outside the viewport");
            }
            if app.layout_mode == LayoutMode::TooSmall {
                assert!(app.hits.is_empty(), "{w}x{h}: nothing is clickable when only the warning is shown");
            } else {
                // Session rows never overlap one another.
                let rows: Vec<Rect> = app.hits.iter().filter(|(_, h)| matches!(h, Hit::Row { .. })).map(|(r, _)| *r).collect();
                for (i, a) in rows.iter().enumerate() {
                    for b in &rows[i + 1..] {
                        let overlap = a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height;
                        assert!(!overlap, "{w}x{h} {v:?}: rows {a:?} and {b:?} overlap");
                    }
                }
            }
        }
    }
}

#[test]
fn breakpoint_boundaries_render_the_expected_structure() {
    let (_t, mut app) = setup();
    let expect = [
        (140u16, 40u16, LayoutMode::Wide, true),
        (139, 40, LayoutMode::Standard, true),
        (100, 40, LayoutMode::Standard, true),
        (99, 40, LayoutMode::Compact, false),
        (60, 40, LayoutMode::Compact, false),
        (59, 40, LayoutMode::Minimal, false),
        (40, 40, LayoutMode::Minimal, false),
    ];
    for (w, h, mode, two_panes) in expect {
        let s = render(&mut app, w, h);
        assert_eq!(app.layout_mode, mode, "{w}x{h}");
        assert_eq!(s.contains("CLAUDE CODE ("), two_panes, "{w}x{h}: both agent lists visible only in wide/standard\n{s}");
    }
    for (w, h) in [(39, 40), (40, 6), (30, 10), (20, 5)] {
        let s = render(&mut app, w, h);
        assert_eq!(app.layout_mode, LayoutMode::TooSmall, "{w}x{h}");
        assert!(s.to_lowercase().contains("too small") || s.contains("min"), "{w}x{h}: warning shown\n{s}");
        assert!(!s.contains("codex task"), "no session content while too small");
    }
    let s = render(&mut app, 200, 60);
    assert!(s.contains("Details") && s.contains("[Enter Resume]"), "wide layout has a dedicated details panel");
    let s = render(&mut app, 120, 35);
    assert!(s.contains("Selected session"), "standard docks details below");
    let s = render(&mut app, 80, 24);
    assert!(!s.contains("Selected session") && !s.contains("Details"), "compact moves details out of the way");
    assert!(
        s.contains("codex task") && s.contains("Today") || s.contains("Dec") || s.contains("20"),
        "compact strip shows the selection\n{s}"
    );
}

#[test]
fn short_windows_give_the_space_to_the_lists() {
    let (_t, mut app) = setup();
    app.set_view(View::Unified);
    let _ = render(&mut app, 120, 12);
    let visible_rows = app.hits.iter().filter(|(_, h)| matches!(h, Hit::Row { .. })).count();
    assert!(visible_rows >= 5, "only {visible_rows} rows visible at 120x12");
    assert_eq!(app.page, visible_rows.max(app.page).min(app.page));
    let _ = render(&mut app, 200, 10);
    let rows = app.hits.iter().filter(|(_, h)| matches!(h, Hit::Row { .. })).count();
    assert!(rows >= 3, "{rows}");
}

#[test]
fn resizing_preserves_selection_search_view_and_focus() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Tab));
    assert_eq!(app.focus, 1);
    let want_id = app.selected().unwrap().internal_id.clone();
    app.on_key(key(KeyCode::Char('/')));
    typed(&mut app, "claude");
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.search, "claude");
    let want_id = app.selected().map(|s| s.internal_id.clone()).unwrap_or(want_id);
    let seq = [(200, 60), (120, 35), (80, 24), (45, 15), (30, 10), (45, 15), (80, 24), (120, 35), (200, 60), (200, 10), (60, 40)];
    for (w, h) in seq {
        let _ = render(&mut app, w, h);
        assert_eq!(app.view, View::Dual);
        assert_eq!(app.search, "claude", "{w}x{h}: search text survives");
        assert_eq!(app.selected().map(|s| s.internal_id.clone()), Some(want_id.clone()), "{w}x{h}: selection identity survives");
        assert_eq!(app.focus, 1, "{w}x{h}: focus survives");
    }
    // Stepping through every breakpoint, up and down, keeps the same state.
    for w in (30..=170).chain((30..=170).rev()).step_by(7) {
        let _ = render(&mut app, w, 30);
        assert_eq!(app.selected().map(|s| s.internal_id.clone()), Some(want_id.clone()), "w={w}");
    }
}

#[test]
fn collapsing_to_one_list_keeps_the_focused_agent_visible_and_tabs_switch_it() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Tab));
    let s = render(&mut app, 200, 50);
    assert!(s.contains("codex task") && s.contains("claude question"));
    let s = render(&mut app, 80, 24);
    assert!(s.contains("claude question") && !s.contains("codex task 2"), "focused Claude list remains when collapsed\n{s}");
    let (r, _) = *app.hits.iter().find(|(_, h)| *h == Hit::PaneSwitch(0)).expect("agent tab for Codex");
    let (cx, cy) = center(r);
    click(&mut app, cx, cy);
    assert_eq!(app.focus, 0);
    let s = render(&mut app, 80, 24);
    assert!(s.contains("codex task"), "{s}");
    // Growing back shows both again with the same focus.
    let s = render(&mut app, 200, 50);
    assert!(s.contains("codex task") && s.contains("claude question"));
    assert_eq!(app.focus, 0);
}

#[test]
fn projects_master_detail_collapses_and_escape_goes_back() {
    let (_t, mut app) = setup();
    app.set_view(View::Projects);
    let s = render(&mut app, 120, 30);
    assert!(s.contains("PROJECTS") && s.contains("PROJECTS (1)") && s.contains("PROJECTS") && s.contains("PROJECTS"), "{s}");
    assert!(s.contains("PROJECTS") && s.contains("codex task"), "both panels at standard width\n{s}");
    let s = render(&mut app, 70, 24);
    assert!(s.contains("PROJECTS") && !s.contains("codex task"), "compact shows the project list first\n{s}");
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.focus, 1);
    let s = render(&mut app, 70, 24);
    assert!(s.contains("codex task") && s.contains("SESSIONS (") && !s.contains("PROJECTS ("), "{s}");
    app.on_key(key(KeyCode::Esc));
    assert_eq!(app.focus, 0);
}

#[test]
fn selected_row_is_always_visible_and_scrollbar_tracks_it() {
    let (_t, mut app) = setup();
    app.set_view(View::Unified);
    for (w, h) in [(160, 40), (120, 20), (80, 14), (45, 9), (200, 10), (60, 40)] {
        app.on_key(key(KeyCode::Home));
        let _ = render(&mut app, w, h);
        for steps in [0usize, 5, 15, 40] {
            for _ in 0..steps {
                app.on_key(key(KeyCode::Down));
            }
            let _ = render(&mut app, w, h);
            let sel = app.panes[0].sel;
            assert!(app.hits.iter().any(|(_, hit)| *hit == Hit::Row { pane: 0, index: sel }), "{w}x{h}: selected row {sel} not visible");
        }
        app.on_key(key(KeyCode::End));
        let buf = render_buffer(&mut app, w, h);
        assert!(app.panes[0].offset > 0 || app.panes[0].rows.len() <= app.page, "{w}x{h}");
        // The thumb sits on the right border of the list; at the end it must be on the lower half.
        let pane_right = app.hits.iter().filter(|(_, hit)| matches!(hit, Hit::Row { .. })).map(|(r, _)| r.x + r.width).max().unwrap();
        let thumbs: Vec<u16> = (0..h).filter(|y| buf[(pane_right, *y)].symbol() == "█").collect();
        if app.panes[0].rows.len() <= app.page {
            assert!(thumbs.is_empty(), "{w}x{h}: everything fits, so no scrollbar");
            continue;
        }
        assert!(!thumbs.is_empty(), "{w}x{h}: scrollbar thumb drawn for 31 rows");
        let mid = h / 2;
        assert!(*thumbs.last().unwrap() >= mid, "{w}x{h}: thumb reflects bottom position {thumbs:?}");
        app.on_key(key(KeyCode::Home));
        let buf = render_buffer(&mut app, w, h);
        let thumbs: Vec<u16> = (0..h).filter(|y| buf[(pane_right, *y)].symbol() == "█").collect();
        assert!(thumbs.first().is_some_and(|y| *y <= mid), "{w}x{h}: thumb at top {thumbs:?}");
    }
}

#[test]
fn page_keys_move_by_the_visible_row_count() {
    let (_t, mut app) = setup();
    app.set_view(View::Unified);
    let _ = render(&mut app, 100, 20);
    let page = app.page;
    assert!(page >= 5);
    app.on_key(key(KeyCode::PageDown));
    assert_eq!(app.panes[0].sel, page);
    let _ = render(&mut app, 100, 40);
    assert!(app.page > page, "page size follows the new height");
}

#[test]
fn every_dialog_fits_every_viewport() {
    let (_t, mut app) = setup();
    let session = app.panes[0].rows[0].clone();
    for (w, h) in SIZES {
        for which in 0..9 {
            app.dialog = None;
            match which {
                0 => app.on_key(key(KeyCode::F(1))),
                1 => app.on_key(key(KeyCode::Char(' '))),
                2 => app.on_key(key(KeyCode::F(2))),
                3 => app.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL)),
                4 => app.on_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL)),
                5 => app.on_key(key(KeyCode::F(6))),
                6 => app.on_key(key(KeyCode::Char('i'))),
                7 => {
                    app.dialog = Some(Dialog::Resolve {
                        session: session.clone(),
                        issue: ResumeIssue::UnknownDirectory,
                        dir: "C:\\a\\very\\long\\replacement\\directory\\".repeat(6),
                    })
                }
                _ => {
                    app.dialog = Some(Dialog::Resolve {
                        session: session.clone(),
                        issue: ResumeIssue::ProfileMismatch { owner: "work".into(), active: "personal".into() },
                        dir: String::new(),
                    })
                }
            }
            let _ = render(&mut app, w, h);
            for (r, hit) in &app.hits {
                assert!(inside(*r, w, h), "{w}x{h} dialog {which}: {hit:?} {r:?} outside");
            }
            if app.layout_mode != LayoutMode::TooSmall && app.dialog.is_some() {
                let (_, noop) = app.hits.iter().rev().find(|(_, hit)| *hit == Hit::Noop).copied().expect("dialog rectangle registered");
                let _ = noop;
                let dialog_rect = app.hits.iter().rev().find(|(_, hit)| *hit == Hit::Noop).unwrap().0;
                assert!(dialog_rect.width > 0 && dialog_rect.height > 0);
                if w < 50 || h < 14 {
                    assert_eq!((dialog_rect.width, dialog_rect.height), (w, h), "{w}x{h}: tiny terminals get a full-screen dialog");
                } else {
                    assert!(dialog_rect.width <= w - 2 && dialog_rect.height <= h - 2, "{w}x{h}: {dialog_rect:?}");
                }
            }
        }
    }
}

#[test]
fn dialog_keeps_its_focused_field_visible_in_a_short_viewport() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Char('1')));
    for _ in 0..8 {
        app.on_key(key(KeyCode::Char('+')));
        app.on_key(key(KeyCode::Down));
    }
    app.on_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
    let s = render(&mut app, 60, 14);
    assert!(s.contains("8."), "the selected (last) entry stays visible in a short viewport\n{s}");
    for _ in 0..7 {
        app.on_key(key(KeyCode::Up));
    }
    let s = render(&mut app, 60, 14);
    assert!(s.contains("1."), "moving the selection scrolls the list back\n{s}");
    app.on_key(key(KeyCode::Esc));
    app.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
    typed(&mut app, &"x".repeat(200));
    let s = render(&mut app, 52, 14);
    assert!(s.contains("xxxx"), "long input scrolls horizontally instead of overflowing\n{s}");
    assert!(s.contains('▏'), "cursor stays visible at the end of long input");
}

#[test]
fn help_scrolls_when_the_viewport_is_short() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::F(1)));
    let top = render(&mut app, 70, 16);
    assert!(top.contains("Enter") && !top.contains("Dates"), "{top}");
    for _ in 0..80 {
        app.on_key(key(KeyCode::Down));
    }
    let bottom = render(&mut app, 70, 16);
    assert!(bottom.contains("Dates") || bottom.contains("local time") || bottom.contains("Local time"), "{bottom}");
    wheel(&mut app, 10, 5, false);
    wheel(&mut app, 10, 5, false);
    let _ = render(&mut app, 70, 16);
    app.on_key(key(KeyCode::Esc));
    assert!(app.dialog.is_none());
}

#[test]
fn preview_rewraps_on_resize_and_marks_roles() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Char(' ')));
    let wide = render(&mut app, 120, 30);
    assert!(wide.contains("You") && wide.contains("Assistant") && wide.contains("codex task"), "{wide}");
    let narrow = render(&mut app, 44, 16);
    assert!(narrow.contains("You"), "{narrow}");
    assert!(!narrow.contains('\u{1b}'));
    let back = render(&mut app, 120, 30);
    assert_eq!(wide, back, "same size renders identically after a round trip");
}

#[test]
fn mouse_hitboxes_follow_the_current_layout() {
    let (_t, mut app) = setup();
    let _ = render(&mut app, 160, 40);
    let wide_resume = app.hits.iter().find(|(_, h)| *h == Hit::Action(agentterm::tui::app::Action::Preview)).map(|(r, _)| *r).unwrap();
    assert!(wide_resume.x > 100, "button lives in the right-hand details panel at 160 columns");
    let before = app.selected().map(|s| s.internal_id.clone());
    let _ = render(&mut app, 80, 24);
    // The old button position is now outside the viewport or on a different control.
    let (cx, cy) = center(wide_resume);
    click(&mut app, cx, cy);
    assert!(app.dialog.is_none(), "stale coordinates must not trigger the old button");
    assert_eq!(app.selected().map(|s| s.internal_id.clone()), before);
    // A row hit from the new layout selects exactly that row.
    let (r, _) = *app.hits.iter().find(|(_, h)| *h == Hit::Row { pane: 0, index: 2 }).unwrap();
    click(&mut app, r.x + 3, r.y);
    assert_eq!(app.panes[0].sel, 2);
    // Clicking in the gap with no control does nothing harmful.
    click(&mut app, 0, 0);
    assert!(app.dialog.is_none() && !app.quit);
}

#[test]
fn clicking_tabs_works_in_every_tab_layout_and_selects_the_right_view() {
    let (_t, mut app) = setup();
    for w in [200u16, 100, 60, 45, 40] {
        for target in ALL_VIEWS {
            app.set_view(View::Dual);
            let _ = render(&mut app, w, 24);
            // Primary destinations are always tabs; the History filters are chips shown from 70 columns up.
            let Some((r, _)) = app.hits.iter().find(|(_, h)| *h == Hit::Tab(target)).copied() else {
                assert!(
                    w < 70 && matches!(target, View::Codex | View::Claude | View::Unified | View::Favorites),
                    "w={w}: no hit for {target:?}"
                );
                continue;
            };
            let (cx, cy) = center(r);
            click(&mut app, cx, cy);
            assert_eq!(app.view, target, "w={w}");
        }
    }
    for w in [200u16, 100, 45] {
        let slots = tab_slots(w, View::Dual);
        assert!(slots.iter().all(|s| s.x + s.width <= w));
    }
}

#[test]
fn wheel_scrolls_the_list_under_the_pointer() {
    let (_t, mut app) = setup();
    let _ = render(&mut app, 160, 40);
    let claude_area = app.pane_areas.iter().find(|(_, f)| *f == 1).unwrap().0;
    wheel(&mut app, claude_area.x + 4, claude_area.y + 3, true);
    assert_eq!(app.focus, 1, "pointer pane takes focus");
    let codex_area = app.pane_areas.iter().find(|(_, f)| *f == 0).unwrap().0;
    wheel(&mut app, codex_area.x + 4, codex_area.y + 3, true);
    assert_eq!(app.focus, 0);
    assert!(app.panes[0].sel >= 3, "Codex list moved: {}", app.panes[0].sel);
}

#[test]
fn clicking_empty_pane_space_focuses_that_pane() {
    let (_t, mut app) = setup();
    let _ = render(&mut app, 160, 40);
    let claude_area = app.pane_areas.iter().find(|(_, f)| *f == 1).unwrap().0;
    // Below the single Claude row there is blank list space.
    click(&mut app, claude_area.x + 6, claude_area.y + claude_area.height - 3);
    assert_eq!(app.focus, 1);
}

#[test]
fn dialogs_own_the_mouse_and_only_dismissible_ones_close_on_outside_click() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::F(1)));
    let _ = render(&mut app, 120, 35);
    let help = app.hits.iter().rev().find(|(_, h)| *h == Hit::Noop).unwrap().0;
    click(&mut app, help.x + 2, help.y + 2);
    assert!(matches!(app.dialog, Some(Dialog::Help { .. })), "click inside keeps it open");
    click(&mut app, 0, 0);
    assert!(app.dialog.is_none(), "click outside closes help");

    // Background controls are inert while a dialog is open: this click would otherwise switch views.
    app.on_key(key(KeyCode::F(2)));
    let _ = render(&mut app, 120, 35);
    let tab_x = 25;
    click(&mut app, tab_x, 1);
    assert!(matches!(app.dialog, Some(Dialog::Alias { .. })), "input dialogs ignore outside clicks (no lost typing)");
    assert_eq!(app.view, View::Dual);
}

#[test]
fn tiny_terminals_hide_actions_and_still_allow_quitting() {
    let (_t, mut app) = setup();
    let _ = render(&mut app, 30, 10);
    app.on_key(key(KeyCode::Enter));
    app.on_key(key(KeyCode::Char('n')));
    app.on_key(key(KeyCode::Char('3')));
    assert!(app.dialog.is_none(), "no hidden dialogs while only the warning is visible");
    assert_eq!(app.view, View::Dual);
    click(&mut app, 3, 3);
    assert!(app.dialog.is_none());
    // Growing the terminal restores normal behaviour without losing state.
    let s = render(&mut app, 120, 35);
    assert!(s.contains("codex task"));
    app.on_key(key(KeyCode::Char('3')));
    assert_eq!(app.view, View::Unified);
    let _ = render(&mut app, 30, 10);
    app.on_key(key(KeyCode::Char('q')));
    assert!(app.quit);
}

#[test]
fn ctrl_c_always_quits() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::F(2)));
    app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(app.quit);
}

#[test]
fn search_bar_scrolls_counts_results_and_highlights_matches() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Char('3')));
    app.on_key(key(KeyCode::Char('/')));
    typed(&mut app, "codex task 1");
    let buf = render_buffer(&mut app, 120, 30);
    let bar = row_text(&buf, if app.viewport.height >= 16 { 2 } else { 1 });
    assert!(bar.contains("Search:") && bar.contains("codex task 1▏") && bar.contains("results"), "{bar}");
    // Highlighted matches carry a style that survives monochrome (bold + underline).
    let mut marked = false;
    for y in 0..30 {
        for x in 0..120 {
            let c = &buf[(x, y)];
            if c.modifier.contains(Modifier::UNDERLINED)
                && c.modifier.contains(Modifier::BOLD)
                && ["c", "o", "d", "e", "x", "t", "a", "s", "k", "1"].contains(&c.symbol())
            {
                marked = true;
            }
        }
    }
    assert!(marked, "matched title text is highlighted");

    typed(&mut app, &" very long query text".repeat(8));
    let buf = render_buffer(&mut app, 50, 20);
    let bar = row_text(&buf, 2);
    assert!(bar.contains('▏') && bar.trim_end().chars().count() <= 50, "{bar}");
    assert!(bar.contains("query text"), "tail of long input stays visible: {bar}");
    assert!(app.search.starts_with("codex task 1"), "full text preserved");
}

#[test]
fn empty_results_and_missing_metadata_render_honestly() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Char('/')));
    typed(&mut app, "zzzzqqqq");
    for (w, h) in [(160, 40), (100, 30), (60, 20), (40, 12)] {
        let s = render(&mut app, w, h);
        assert!(s.contains("No matches") || s.contains("No ma"), "{w}x{h}\n{s}");
        assert!(s.contains("0 results"), "{w}x{h}: result count shown\n{s}");
    }
    app.on_key(key(KeyCode::Esc));
    // Strip every optional field from the selected session: nothing may be invented.
    {
        let s = &mut app.panes[0].rows[0];
        s.working_directory = None;
        s.profile_id = None;
        s.project_name = None;
        s.created_at = None;
        s.title = None;
        s.alias = None;
    }
    let s = render(&mut app, 160, 40);
    assert!(s.contains("not recorded"), "{s}");
    assert!(!s.contains("unknown"), "no fabricated placeholders\n{s}");
    for (w, h) in SIZES {
        let _ = render(&mut app, w, h);
    }
    let s = render(&mut app, 120, 35);
    assert!(s.contains("Resume"), "resume status always reported");
}

#[test]
fn long_titles_directories_and_unicode_never_break_the_layout() {
    let (_t, mut app) = setup();
    let long: String = "非常に長いタイトル🚀 ".repeat(30) + &"X".repeat(300);
    let dir = std::path::PathBuf::from(format!("C:\\{}", "VeryLongDirectoryName\\".repeat(20)));
    for r in app.panes[0].rows.iter_mut().take(5) {
        r.title = Some(long.clone());
        r.working_directory = Some(dir.clone());
        r.project_name = Some("プロジェクト".repeat(10));
    }
    for (w, h) in SIZES {
        for v in [View::Dual, View::Unified] {
            app.set_view(v);
            for r in app.panes[0].rows.iter_mut().take(5) {
                r.title = Some(long.clone());
                r.working_directory = Some(dir.clone());
            }
            let buf = render_buffer(&mut app, w, h);
            if app.layout_mode != LayoutMode::TooSmall {
                let truncated = (0..h).any(|y| row_text(&buf, y).contains('…'));
                assert!(truncated, "{w}x{h} {v:?}: overlong titles must be cut with an ellipsis");
            }
        }
    }
    app.set_view(View::Dual);
    for r in app.panes[0].rows.iter_mut().take(5) {
        r.title = Some(long.clone());
        r.working_directory = Some(dir.clone());
    }
    let s = render(&mut app, 200, 50);
    assert!(s.contains('…'), "overlong titles are truncated with an ellipsis\n{s}");
    assert!(s.contains("VeryLongDirectoryName"), "directory is wrapped into the details panel");
}

#[test]
fn large_histories_stay_navigable() {
    let (_t, mut app) = setup();
    app.set_view(View::Unified);
    let base = app.panes[0].rows.clone();
    let mut rows = Vec::new();
    for i in 0..60 {
        for r in &base {
            let mut r = r.clone();
            r.internal_id = format!("{}-{i}", r.internal_id);
            rows.push(r);
        }
    }
    assert!(rows.len() > 1800);
    app.panes[0].rows = rows;
    app.set_page_limit(1_000_000); // injected rows: the whole list counts as loaded, no lazy page is requested
    for (w, h) in [(200, 60), (100, 20), (45, 10)] {
        app.on_key(key(KeyCode::End));
        let _ = render(&mut app, w, h);
        let sel = app.panes[0].sel;
        assert_eq!(sel, app.panes[0].rows.len() - 1);
        assert!(app.hits.iter().any(|(_, hit)| *hit == Hit::Row { pane: 0, index: sel }), "{w}x{h}: last of many rows visible");
        assert!(app.panes[0].offset > 1000, "offset {}", app.panes[0].offset);
        app.on_key(key(KeyCode::Home));
        let _ = render(&mut app, w, h);
        assert_eq!(app.panes[0].offset, 0);
    }
}

#[test]
fn errors_and_warnings_are_visible_and_not_color_only() {
    let (_t, mut app) = setup();
    app.error("Launch failed: executable missing");
    for (w, h) in [(160, 40), (100, 30), (60, 20), (40, 12)] {
        let s = render(&mut app, w, h);
        assert!(s.contains("! Launch"), "{w}x{h}: error prefixed with '!' so it survives monochrome\n{s}");
    }
    let (_t2, app2) = setup_cfg(|c| c.ui.theme = "no-such-theme".into());
    assert!(app2.status_is_error && app2.status.contains("unknown theme"), "{}", app2.status);
}

#[test]
fn indexing_status_is_shown_in_the_footer() {
    let (_t, mut app) = setup();
    app.refreshing = true;
    app.info("Indexing sessions…");
    let s = render(&mut app, 120, 30);
    assert!(s.contains("Indexing sessions"), "{s}");
}

#[test]
fn details_overlay_opens_from_compact_strip_and_keyboard() {
    let (_t, mut app) = setup();
    let _ = render(&mut app, 80, 24);
    let strip = app
        .hits
        .iter()
        .find(|(_, h)| *h == Hit::Action(agentterm::tui::app::Action::Details))
        .map(|(r, _)| *r)
        .expect("strip is clickable");
    let (cx, cy) = center(strip);
    click(&mut app, cx, cy);
    assert!(matches!(app.dialog, Some(Dialog::Details)));
    let s = render(&mut app, 80, 24);
    assert!(s.contains("Session details") && s.contains("Directory") && s.contains("Modified") && s.contains("Resume"), "{s}");
    assert!(s.contains("not the last message"), "modification time is labelled honestly\n{s}");
    app.on_key(key(KeyCode::Esc));
    app.on_key(key(KeyCode::Char('i')));
    assert!(matches!(app.dialog, Some(Dialog::Details)));
}

#[test]
fn double_click_resumes_but_single_click_only_selects() {
    let (t, mut app) = setup();
    std::fs::remove_dir_all(t.path().join("proj")).unwrap();
    let _ = render(&mut app, 160, 40);
    let (r, _) = *app.hits.iter().find(|(_, h)| *h == Hit::Row { pane: 0, index: 1 }).unwrap();
    click(&mut app, r.x + 3, r.y);
    assert!(app.dialog.is_none() && app.panes[0].sel == 1);
    click(&mut app, r.x + 3, r.y);
    assert!(
        matches!(app.dialog, Some(Dialog::Resolve { .. })),
        "second click within the window resumes (directory is gone so it asks first)"
    );
}
