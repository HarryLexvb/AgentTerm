//! The saved-workspace editor over an ordered, unbounded list of entries (no terminal is started).
mod common;
use agentterm::domain::AgentId;
use agentterm::workspaces::{Entry, Layout, Workspace};
use common::*;
use ratatui::crossterm::event::KeyCode;

fn open_editor(app: &mut agentterm::tui::app::App, ws: Workspace) {
    app.dialog = Some(agentterm::tui::app::Dialog::WsEdit { ws, is_new: true, row: 0, editing: false });
}

fn current(app: &agentterm::tui::app::App) -> Workspace {
    match &app.dialog {
        Some(agentterm::tui::app::Dialog::WsEdit { ws, .. }) => ws.clone(),
        _ => panic!("the editor is not open"),
    }
}

fn entry(a: AgentId, dir: &str) -> Entry {
    Entry::new_session(a, dir)
}

#[test]
fn entries_can_be_added_removed_reordered_and_retargeted_with_keys() {
    let (_t, mut app) = setup();
    let dir = app.cwd.to_string_lossy().into_owned();
    open_editor(&mut app, Workspace::new("W", vec![entry(AgentId::CODEX, &dir), entry(AgentId::CLAUDE, &dir)]));
    // Rows: name, layout, entry 1, entry 2, add, save.
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Char(' ')));
    assert_eq!(current(&app).layout, Layout::Stacked, "Space on the layout row toggles it");
    app.on_key(key(KeyCode::Down)); // entry 1
    app.on_key(key(KeyCode::Char('>')));
    let ws = current(&app);
    assert_eq!(ws.entries.iter().map(|e| e.agent).collect::<Vec<_>>(), [AgentId::CLAUDE, AgentId::CODEX], "moved later");
    app.on_key(key(KeyCode::Char('<')));
    assert_eq!(current(&app).entries[0].agent, AgentId::CODEX, "and back");
    app.on_key(key(KeyCode::Char('a'))); // appends a third entry (a second Codex)
    assert_eq!(current(&app).entries.len(), 3);
    app.on_key(key(KeyCode::Char('g')));
    assert_eq!(current(&app).entries[2].agent, AgentId::CLAUDE, "g cycles the agent of the entry under the cursor");
    app.on_key(key(KeyCode::Char('x')));
    assert_eq!(current(&app).entries.len(), 2, "x removes it");
    let s = render(&mut app, 120, 35);
    assert!(s.contains("1. Codex") && s.contains("2. Claude") && s.contains("[ + Add entry ]") && s.contains("[ Save ]"), "{s}");
}

#[test]
fn several_distinct_sessions_of_one_agent_are_allowed_and_the_same_session_twice_is_not() {
    let (_t, mut app) = setup();
    let dir = app.cwd.to_string_lossy().into_owned();
    let sessions = app.store.query(&agentterm::storage::Filter { agent: Some(AgentId::CODEX), limit: 2, ..Default::default() }).unwrap();
    let mk = |i: usize| Entry { session: Some(sessions[i].native_id.clone()), ..entry(AgentId::CODEX, &dir) };
    // Two different Codex sessions: valid.
    let ok = Workspace::new("two", vec![mk(0), mk(1)]);
    assert!(!ok.has_duplicate_session());
    assert!(agentterm::workspaces::check_workspace(&ok, &app.store, &app.adapters, &[]).iter().all(|(_, s, _)| s.is_ready()));
    // The same session twice: blocked by validation, and the editor refuses to save it.
    let dup = Workspace::new("dup", vec![mk(0), mk(0)]);
    let checked = agentterm::workspaces::check_workspace(&dup, &app.store, &app.adapters, &[]);
    assert!(checked[0].1.is_ready() && !checked[1].1.is_ready(), "the second copy is the one blocked: {:?}", checked[1].1);
    open_editor(&mut app, dup);
    app.on_key(key(KeyCode::Char('s')));
    assert!(app.status_is_error && app.status.contains("same session"), "{}", app.status);
    assert!(app.workspaces.items.is_empty(), "nothing was saved");
}

#[test]
fn unavailable_agents_and_unsupported_capabilities_block_launch_with_a_reason_and_keep_the_entry() {
    let (_t, mut app) = setup();
    let dir = app.cwd.to_string_lossy().into_owned();
    let ghost = AgentId::new("ghost").unwrap();
    let ws = Workspace::new("w", vec![entry(AgentId::CODEX, &dir), entry(ghost, &dir)]);
    let id = app.workspaces.add(ws).unwrap();
    app.reload_aux();
    let w = app.workspaces.get(&id).unwrap().clone();
    let checked = agentterm::workspaces::check_workspace(&w, &app.store, &app.adapters, &[]);
    assert!(checked[0].1.is_ready());
    assert!(checked[1].1.describe().contains("not available"), "{}", checked[1].1.describe());
    // The saved file still holds the entry for the temporarily unavailable agent.
    let text = std::fs::read_to_string(agentterm::workspaces::WorkspaceStore::path_for(&app.paths)).unwrap();
    assert!(text.contains("\"ghost\""), "{text}");
    // Launching from the list refuses (nothing starts) and opens the editor with the reason.
    app.dialog = None;
    app.on_key(key(KeyCode::Char('7')));
    app.on_key(key(KeyCode::Enter));
    assert!(app.status_is_error && app.status.contains("not available"), "{}", app.status);
    let launches = agentterm::registry::Registry::open(&app.paths).map(|r| r.list().unwrap_or_default().len()).unwrap_or(0);
    assert_eq!(launches, 0, "nothing was started");
}

#[test]
fn a_disabled_agent_blocks_its_entries_but_history_and_the_entry_remain() {
    let (_t, app) = setup();
    let dir = app.cwd.to_string_lossy().into_owned();
    let ws = Workspace::new("w", vec![entry(AgentId::CODEX, &dir), entry(AgentId::CLAUDE, &dir)]);
    app.adapters.iter().find(|a| a.kind() == AgentId::CLAUDE).unwrap().set_launch_enabled(false);
    let checked = agentterm::workspaces::check_workspace(&ws, &app.store, &app.adapters, &[]);
    assert!(checked[0].1.is_ready());
    assert!(checked[1].1.describe().contains("disabled"), "{}", checked[1].1.describe());
    assert_eq!(ws.entries.len(), 2);
}

#[test]
fn the_editor_has_no_fixed_entry_limit_below_the_defensive_bound() {
    let (_t, mut app) = setup();
    let dir = app.cwd.to_string_lossy().into_owned();
    let many: Vec<Entry> = (0..12).map(|_| entry(AgentId::CODEX, &dir)).collect();
    open_editor(&mut app, Workspace::new("big", many));
    for (w, h) in [(120u16, 35u16), (60, 20), (44, 14)] {
        let s = render(&mut app, w, h);
        assert!(s.contains("Edit workspace") || s.contains("New workspace"), "{w}x{h}\n{s}");
    }
    app.on_key(key(KeyCode::Char('s')));
    assert_eq!(app.workspaces.items[0].entries.len(), 12);
}
