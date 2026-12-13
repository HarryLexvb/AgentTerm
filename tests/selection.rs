//! Transient workspace selection: staging any sessions, ordering, removal, stale and disabled entries, responsive
//! controls and keyboard/mouse equivalence (no terminal is started by these tests).
mod common;
use agentterm::domain::AgentId;
use agentterm::launch;
use agentterm::tui::app::{Action, App, Dialog, Hit, PairMode, View};
use common::*;
use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

fn click_action(app: &mut App, a: Action) {
    let (r, _) = *app.hits.iter().find(|(_, h)| *h == Hit::Action(a)).unwrap_or_else(|| panic!("no visible control for {a:?}"));
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: r.x + r.width / 2,
        row: r.y,
        modifiers: KeyModifiers::NONE,
    });
}

/// Stages `n` distinct Codex sessions from the Codex list.
fn stage_codex(app: &mut App, n: usize) {
    app.on_key(key(KeyCode::Char('1')));
    for i in 0..n {
        app.on_key(key(KeyCode::Char('+')));
        if i + 1 < n {
            app.on_key(key(KeyCode::Down));
        }
    }
}

fn stage_claude(app: &mut App) {
    app.on_key(key(KeyCode::Char('2')));
    app.on_key(key(KeyCode::Char('+')));
}

fn agents(app: &App) -> Vec<AgentId> {
    app.staged.iter().map(|s| s.agent()).collect()
}

#[test]
fn several_distinct_sessions_of_one_agent_and_other_agents_can_be_staged_in_order() {
    let (_t, mut app) = setup();
    stage_codex(&mut app, 3);
    assert_eq!(app.staged.len(), 3);
    let ids: Vec<_> = app.staged.iter().map(|s| s.session.as_ref().unwrap().internal_id.clone()).collect();
    assert!(ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2], "three distinct Codex sessions");
    stage_claude(&mut app);
    assert_eq!(agents(&app), [AgentId::CODEX, AgentId::CODEX, AgentId::CODEX, AgentId::CLAUDE]);
    assert!(app.staged.iter().all(|s| s.problem.is_none()));
}

#[test]
fn staging_the_same_session_twice_is_refused() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Char('1')));
    app.on_key(key(KeyCode::Char('+')));
    app.on_key(key(KeyCode::Char('+')));
    assert_eq!(app.staged.len(), 1);
    assert!(app.status.contains("already"), "{}", app.status);
}

#[test]
fn a_codex_claude_pair_follows_the_configured_default_order_until_reordered() {
    let (_t, mut app) = setup();
    stage_claude(&mut app);
    app.on_key(key(KeyCode::Char('1')));
    app.on_key(key(KeyCode::Char('+')));
    assert_eq!(agents(&app), [AgentId::CODEX, AgentId::CLAUDE], "default pane_order is codex first");
    let (_t, mut app) = setup_cfg(|c| c.terminal.pane_order = "claude-first".into());
    stage_claude(&mut app);
    app.on_key(key(KeyCode::Char('1')));
    app.on_key(key(KeyCode::Char('+')));
    assert_eq!(agents(&app), [AgentId::CLAUDE, AgentId::CODEX]);
}

#[test]
fn reorder_remove_and_clear_work_from_the_dialog_by_key_and_by_mouse() {
    let (_t, mut app) = setup();
    stage_codex(&mut app, 3);
    let order = |app: &App| app.staged.iter().map(|s| s.session.as_ref().unwrap().internal_id.clone()).collect::<Vec<_>>();
    let start = order(&app);
    app.on_key(key(KeyCode::Char('W')));
    assert!(matches!(app.dialog, Some(Dialog::Staging)));
    let s = render(&mut app, 120, 35);
    assert!(s.contains("Workspace selection (3)") && s.contains("1.") && s.contains("3.") && s.contains("[Launch >]"), "{s}");
    // Keyboard: select the last, move it up.
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Char('<')));
    let by_key = order(&app);
    assert_eq!(by_key, [start[0].clone(), start[2].clone(), start[1].clone()]);
    // Mouse: the same action on the (now) last entry.
    let _ = render(&mut app, 120, 35);
    click_action(&mut app, Action::StageMove(2, true));
    assert_eq!(order(&app), [start[0].clone(), start[1].clone(), start[2].clone()], "mouse reorder equals keyboard reorder");
    // Remove by mouse, then by key.
    let _ = render(&mut app, 120, 35);
    click_action(&mut app, Action::Unstage(0));
    assert_eq!(order(&app), [start[1].clone(), start[2].clone()]);
    app.on_key(key(KeyCode::Char('x')));
    assert_eq!(app.staged.len(), 1);
    click_action(&mut app, Action::ClearPair);
    assert!(app.staged.is_empty());
}

#[test]
fn a_stale_selection_is_kept_flagged_and_blocks_launch_until_removed() {
    let (_t, mut app) = setup();
    stage_codex(&mut app, 2);
    stage_claude(&mut app);
    // The Claude session vanishes from the index (deleted elsewhere), then a refresh validates the selection.
    let gone = app.staged[2].session.as_ref().unwrap().source_path.clone();
    app.store.remove_path(&gone.to_string_lossy()).unwrap();
    app.reload();
    assert_eq!(app.staged.len(), 3, "nothing is dropped silently");
    assert!(app.staged[2].problem.as_deref().is_some_and(|p| p.contains("no longer in the index")), "{:?}", app.staged[2].problem);
    assert!(app.staged[0].problem.is_none() && app.staged[1].problem.is_none());
    let s = {
        app.on_key(key(KeyCode::Char('W')));
        render(&mut app, 120, 35)
    };
    assert!(s.contains("no longer in the index"), "{s}");
    app.on_key(key(KeyCode::Enter));
    assert!(app.status_is_error && app.status.contains("Remove it"), "{}", app.status);
    let launches = agentterm::registry::Registry::open(&app.paths).map(|r| r.list().unwrap_or_default().len()).unwrap_or(0);
    assert_eq!(launches, 0, "nothing was started");
    assert!(matches!(app.dialog, Some(Dialog::Staging)), "the dialog stays open so the entry can be removed");
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Char('x')));
    assert_eq!(app.staged.len(), 2);
}

#[test]
fn disabled_agents_cannot_be_staged_and_a_staged_one_that_gets_disabled_is_flagged() {
    let (_t, mut app) = setup();
    stage_codex(&mut app, 1);
    let claude = app.adapters.iter().find(|a| a.kind() == AgentId::CLAUDE).unwrap();
    claude.set_launch_enabled(false);
    app.on_key(key(KeyCode::Char('2')));
    app.on_key(key(KeyCode::Char('+')));
    assert_eq!(app.staged.len(), 1, "a disabled agent is not added");
    assert!(app.status_is_error && app.status.contains("disabled"), "{}", app.status);
    assert!(!app.launchable_agents().contains(&AgentId::CLAUDE), "hidden from ordinary launch choices");
    // History stays readable.
    assert!(app.panes.iter().any(|p| p.rows.iter().any(|s| s.agent == AgentId::CLAUDE)));
    // Disabling an agent that is already staged flags it instead of launching it.
    let codex = app.adapters.iter().find(|a| a.kind() == AgentId::CODEX).unwrap();
    codex.set_launch_enabled(false);
    app.reload();
    assert!(app.staged[0].problem.as_deref().is_some_and(|p| p.contains("disabled")), "{:?}", app.staged[0].problem);
}

#[test]
fn unsupported_pane_counts_are_refused_with_an_alternative_never_substituted() {
    let (_t, mut app) = setup();
    stage_codex(&mut app, 3);
    stage_claude(&mut app);
    // Four sessions are a verified 2x2 grid; a fifth (a new-session entry) is beyond what one tab arranges.
    assert!(PairMode::Side.available(4) && !PairMode::Side.available(launch::MAX_PANES + 1));
    let _ = render(&mut app, 120, 35);
    app.on_key(key(KeyCode::Char('W')));
    app.on_key(key(KeyCode::Char('a')));
    assert_eq!(app.staged.len(), 5, "{}", app.status);
    app.on_key(key(KeyCode::Esc));
    assert_eq!(app.pair_mode, PairMode::Side);
    app.on_key(key(KeyCode::Char('L')));
    assert!(app.status_is_error && app.status.contains("separate tabs"), "{}", app.status);
    assert_eq!(app.staged.len(), 5, "the selection is untouched");
    let launches = agentterm::registry::Registry::open(&app.paths).map(|r| r.list().unwrap_or_default().len()).unwrap_or(0);
    assert_eq!(launches, 0, "no silent switch to tabs or windows");
    // Splits are not offered for this many; Tabs is.
    app.on_key(key(KeyCode::Char('V')));
    assert_eq!(app.pair_mode, PairMode::Tabs, "V skips arrangements that cannot open this selection");
    let s = render(&mut app, 200, 40);
    assert!(
        s.contains("(-)") && s.contains("(*)[A][B][C][D] Tabs"),
        "unavailable splits are shown as such
{s}"
    );
}

#[test]
fn the_strip_and_dialog_stay_usable_at_every_size_with_several_entries() {
    let (_t, mut app) = setup();
    stage_codex(&mut app, 3);
    stage_claude(&mut app);
    for (w, h) in [(240u16, 60u16), (140, 35), (100, 30), (80, 24), (60, 20), (45, 15), (40, 12), (30, 8)] {
        let s = render(&mut app, w, h);
        for (r, hit) in &app.hits {
            if matches!(hit, Hit::Action(_)) {
                assert!(r.x + r.width <= w && r.y < h, "{w}x{h}: control outside the viewport {r:?}");
            }
        }
        if w >= 40 && h >= 12 {
            assert!(app.hits.iter().any(|(_, h)| *h == Hit::Action(Action::LaunchPair)), "{w}x{h}: Launch reachable\n{s}");
            assert!(app.hits.iter().any(|(_, h)| *h == Hit::Action(Action::StagedList)), "{w}x{h}: list reachable");
        }
    }
    let _ = render(&mut app, 120, 35);
    app.on_key(key(KeyCode::Char('W')));
    for (w, h) in [(120u16, 35u16), (80, 24), (60, 20), (44, 14)] {
        let s = render(&mut app, w, h);
        assert!(s.contains("Workspace selection"), "{w}x{h}\n{s}");
        for (r, hit) in &app.hits {
            if matches!(hit, Hit::Action(_)) {
                assert!(r.x + r.width <= w && r.y < h, "{w}x{h}: control outside the viewport {r:?}");
            }
        }
    }
}

#[test]
fn the_selection_survives_refresh_and_resize_and_is_saved_as_an_ordered_workspace() {
    let (_t, mut app) = setup();
    stage_codex(&mut app, 2);
    stage_claude(&mut app);
    let before = agents(&app);
    app.reload();
    let _ = render(&mut app, 50, 15);
    let _ = render(&mut app, 160, 40);
    assert_eq!(agents(&app), before);
    app.on_key(key(KeyCode::Char('W')));
    app.on_key(key(KeyCode::Char('s')));
    assert!(matches!(app.dialog, Some(Dialog::WsName { .. })));
    app.on_key(key(KeyCode::Enter));
    let w = &app.workspaces.items[0];
    assert_eq!(w.entries.iter().map(|e| e.agent).collect::<Vec<_>>(), before);
    assert!(w.entries.iter().all(|e| e.session.is_some()));
    assert!(!w.has_duplicate_session());
}

#[test]
fn new_session_entries_can_be_added_and_change_agent_but_existing_sessions_cannot() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Char('W')));
    app.on_key(key(KeyCode::Char('a')));
    assert_eq!(app.staged.len(), 1);
    assert!(app.staged[0].session.is_none());
    let first = app.staged[0].agent();
    app.on_key(key(KeyCode::Char('g')));
    assert_ne!(app.staged[0].agent(), first, "g cycles to the next launchable agent");
    app.on_key(key(KeyCode::Esc));
    stage_codex(&mut app, 1);
    app.on_key(key(KeyCode::Char('W')));
    assert!(matches!(app.dialog, Some(Dialog::Staging)), "dialog open; staged_sel={}", app.staged_sel);
    let at = app.staged.iter().position(|s| s.session.is_some()).unwrap();
    app.staged_sel = at;
    app.on_key(key(KeyCode::Char('g')));
    assert!(app.status_is_error, "an existing session keeps its agent: {}", app.status);
    assert_eq!(app.staged[at].agent(), AgentId::CODEX);
}

#[test]
fn the_tip_is_dismissed_once_and_stays_dismissed() {
    let (_t, mut app) = setup();
    let _ = render(&mut app, 140, 35);
    click_action(&mut app, Action::DismissTip);
    assert!(!render(&mut app, 140, 35).contains("Tip:"));
    assert!(app.paths.data_dir.join("tip.dismissed").exists());
}

#[test]
fn enter_can_be_configured_to_stage_instead_of_resume() {
    let (_t, mut app) = setup_cfg(|c| c.ui.enter_opens = "split".into());
    app.on_key(key(KeyCode::Char('1')));
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.staged.len(), 1);
    assert!(app.dialog.is_none(), "Enter stages and opens nothing");
}

#[test]
fn mouse_staging_matches_the_keyboard_and_the_arrangement_is_selectable() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Char('1')));
    let s = render(&mut app, 140, 35);
    assert!(s.contains("[+ Add]") && s.contains("Tip:"), "first-use tip with a visible Add control\n{s}");
    click_action(&mut app, Action::Stage);
    assert_eq!(app.staged.len(), 1, "click stages like '+'");
    app.on_key(key(KeyCode::Down));
    click_action(&mut app, Action::Stage);
    let s = render(&mut app, 200, 40);
    assert!(
        s.contains("Selection 2")
            && s.contains("(*)[A|B] Side")
            && s.contains("( )[A/B] Stacked")
            && s.contains("Tabs")
            && s.contains("Window"),
        "{s}"
    );
    click_action(&mut app, Action::SetMode(PairMode::Tabs));
    assert_eq!(app.pair_mode, PairMode::Tabs);
    app.on_key(key(KeyCode::Char('V')));
    assert_eq!(app.pair_mode, PairMode::Window);
    app.on_key(key(KeyCode::Char('V')));
    assert_eq!(app.pair_mode, PairMode::Side, "V cycles through every arrangement");
    click_action(&mut app, Action::ClearPair);
    assert!(app.staged.is_empty());
    assert_eq!(app.view, View::Codex);
}

#[test]
fn launching_an_empty_selection_never_picks_rows_for_the_user() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Char('1')));
    app.on_key(key(KeyCode::Char('L')));
    assert!(app.status_is_error && app.status.contains("Nothing selected"), "{}", app.status);
    assert!(app.staged.is_empty());
}
