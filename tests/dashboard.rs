//! Dashboard and quick-launch safety: the most recent session is only ever resumed when the regular checks pass,
//! and an unavailable one is explained instead of being replaced by another session.
mod common;
use agentterm::domain::AgentId;
use agentterm::quick::{self, LastSession};
use agentterm::tui::app::{DashItem, Dialog, View};
use common::*;
use ratatui::crossterm::event::KeyCode;
use std::time::{Duration, SystemTime};

/// Adds a newer *archived* Codex session (never resumable by the agent) and re-indexes.
fn add_newest_archived(app: &mut agentterm::tui::app::App, root: &std::path::Path) {
    let dir = root.join("codex/archived_sessions");
    std::fs::create_dir_all(&dir).unwrap();
    let id = "99999999-0000-4000-8000-000000000099";
    let cwd = root.join("proj").to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    let p = dir.join(format!("rollout-x-{id}.jsonl"));
    std::fs::write(
        &p,
        format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":\"{cwd}\",\"timestamp\":\"2026-12-02T10:00:00Z\"}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"archived newest\"}}]}}}}\n"),
    )
    .unwrap();
    std::fs::File::options().write(true).open(&p).unwrap().set_modified(SystemTime::now() + Duration::from_secs(3600)).unwrap();
    agentterm::indexer::refresh(&mut app.store, &app.adapters, &app.cfg).unwrap();
}

#[test]
fn last_session_is_ready_when_safe_and_blocked_without_substitution_when_not() {
    let (t, mut app) = setup();
    match quick::last_session(&app.store, &app.adapters, AgentId::CODEX).unwrap() {
        LastSession::Ready(s) => assert_eq!(s.agent, AgentId::CODEX),
        other => panic!("expected Ready, got {other:?}"),
    }
    add_newest_archived(&mut app, t.path());
    match quick::last_session(&app.store, &app.adapters, AgentId::CODEX).unwrap() {
        LastSession::Blocked { session, reason } => {
            assert!(session.archived && session.title.as_deref().unwrap_or("").contains("archived newest"));
            assert!(reason.to_lowercase().contains("archived"), "{reason}");
        }
        other => panic!("the newest session is archived, so nothing may be resumed automatically: {other:?}"),
    }
    // The Claude agent is unaffected.
    assert!(matches!(quick::last_session(&app.store, &app.adapters, AgentId::CLAUDE).unwrap(), LastSession::Ready(_)));
}

#[test]
fn dashboard_renders_at_every_size_and_lists_actions_and_sections() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Char('8')));
    assert_eq!(app.view, View::Dashboard);
    for (w, h) in [(200, 60), (140, 40), (120, 35), (100, 30), (80, 24), (60, 16), (50, 14), (40, 12), (30, 8), (20, 5)] {
        let s = render(&mut app, w, h);
        assert!(!s.is_empty(), "{w}x{h}");
    }
    let s = render(&mut app, 120, 35);
    assert!(s.contains("DASHBOARD") && s.contains("Quick actions"), "{s}");
    assert!(s.contains("Resume last Codex") && s.contains("Resume last Claude"), "{s}");
    assert!(s.contains("New Codex session") && s.contains("Open all history"), "{s}");
    assert!(s.contains("Recent sessions") && s.contains("Projects"), "{s}");
    assert!(s.contains("Sync:") && s.contains("Codex found") || s.contains("Codex not found"), "agent availability is shown\n{s}");
}

#[test]
fn dashboard_keyboard_and_mouse_navigation_open_the_right_things() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Char('8')));
    render(&mut app, 120, 35);
    // Row order: resume Codex, resume Claude, new Codex, new Claude, history Codex, history Claude, history all.
    for _ in 0..2 {
        app.on_key(key(KeyCode::Down));
    }
    app.on_key(key(KeyCode::Enter));
    assert!(matches!(app.dialog, Some(Dialog::NewSession { agent: AgentId::CODEX, .. })), "new-session row opens the regular dialog");
    app.on_key(key(KeyCode::Esc));
    for _ in 0..4 {
        app.on_key(key(KeyCode::Down));
    }
    assert!(matches!(app.selected_dash(), Some(DashItem::OpenHistory(None))));
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.view, View::Unified);
    // Back on the dashboard, a click selects and a double click activates.
    app.on_key(key(KeyCode::Char('8')));
    render(&mut app, 120, 35);
    let rect = app.hits.iter().find(|(_, h)| *h == agentterm::tui::app::Hit::Aux(6)).map(|(r, _)| *r).expect("row hitbox");
    use ratatui::crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let click = |app: &mut agentterm::tui::app::App| {
        app.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x + 4,
            row: rect.y,
            modifiers: KeyModifiers::NONE,
        })
    };
    click(&mut app);
    assert_eq!(app.view, View::Dashboard);
    assert!(matches!(app.selected_dash(), Some(DashItem::OpenHistory(None))));
    click(&mut app);
    assert_eq!(app.view, View::Unified, "double click runs the row");
}

#[test]
fn blocked_last_session_is_explained_and_opens_resolution_not_a_launch() {
    let (t, mut app) = setup();
    add_newest_archived(&mut app, t.path());
    app.on_key(key(KeyCode::Char('8')));
    let s = render(&mut app, 140, 40);
    assert!(s.contains("Last Codex session unavailable") && s.to_lowercase().contains("archived"), "{s}");
    app.on_key(key(KeyCode::Enter)); // first row: resume last Codex
    assert!(app.status.contains("No other session was chosen") || app.dialog.is_some(), "status: {}", app.status);
    assert!(matches!(app.dialog, Some(Dialog::Resolve { .. })), "an archived session opens the resolution dialog, never a launch");
}

#[test]
fn startup_view_can_be_the_dashboard_via_config() {
    let (_t, app) = setup_cfg(|c| c.ui.startup_view = "dashboard".into());
    assert_eq!(app.cfg.ui.startup_view, "dashboard");
    assert!(agentterm::config::Config::parse("[ui]\nstartup_view = \"dashboard\"\n").is_ok());
}
