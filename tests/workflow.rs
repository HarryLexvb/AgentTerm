//! v0.2.0 workflows: active sessions, duplicate-launch protection, workspaces, profiles and sync status.
//! Nothing here launches a terminal or an agent: every path under test stops before `launch_calls`.
mod common;
use agentterm::config::ProfileConfig;
use agentterm::domain::AgentId;
use agentterm::launch::{AgentCall, wt_arguments_with};
use agentterm::registry::{Launch, LaunchState, Probe, ProcessProbe, Registry, now_secs};
use agentterm::sync::SyncState;
use agentterm::tui::app::{App, Dialog, View};
use agentterm::workspaces::{Entry, Layout, Workspace, WorkspaceStore};
use common::*;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

struct Fake(HashMap<u32, Probe>);
impl ProcessProbe for Fake {
    fn probe(&self, pid: u32) -> Probe {
        self.0.get(&pid).copied().unwrap_or(Probe::Gone)
    }
}

fn typed(app: &mut App, s: &str) {
    for c in s.chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
}

fn launch(id: &str, agent: AgentId, native: Option<&str>, state: LaunchState, pid: Option<u32>) -> Launch {
    let mut l = Launch::starting(id.into(), agent, Path::new(r"C:\work\proj"), native.map(str::to_string), None, now_secs() - 90);
    l.state = state;
    l.agent_pid = pid;
    l.agent_created = pid.map(|_| 777);
    l.wrapper_pid = Some(1);
    l
}

fn add(app: &App, l: &Launch) {
    Registry::open(&app.paths).unwrap().insert(l).unwrap();
}

const SIZES: [(u16, u16); 6] = [(200, 60), (120, 35), (80, 24), (60, 16), (45, 10), (30, 6)];

#[test]
fn active_view_shows_only_verified_state_with_text_labels() {
    let (_t, mut app) = setup();
    app.probe = Box::new(Fake([(42, Probe::Alive { created: 777 })].into()));
    add(&app, &launch("aaaaaaaaaaaaaaa1", AgentId::CODEX, Some("sid-run"), LaunchState::Running, Some(42)));
    add(&app, &launch("aaaaaaaaaaaaaaa2", AgentId::CLAUDE, None, LaunchState::Running, Some(43))); // process gone
    add(&app, &launch("aaaaaaaaaaaaaaa3", AgentId::CODEX, None, LaunchState::Starting, None)); // 90 s old, never reported
    app.on_key(key(KeyCode::Char('6')));
    assert_eq!(app.view, View::Active);
    let s = render(&mut app, 120, 35);
    assert!(s.contains("ACTIVE SESSIONS (3)"), "{s}");
    assert!(s.contains("Running") && s.contains("Exited") && s.contains("Unknown"), "every state carries a word, not only a color\n{s}");
    assert!(!s.contains("Starting"), "an unreported launch is Unknown, never Starting or Running after the grace period\n{s}");
    for st in [LaunchState::Running, LaunchState::Exited, LaunchState::Unknown] {
        assert!(app.active.iter().any(|l| l.state == st), "{st:?}");
    }
    for (w, h) in SIZES {
        let _ = render(&mut app, w, h); // all layout modes incl. too small must not panic
    }
}

#[test]
fn active_view_never_offers_to_terminate_and_only_forgets_finished_records() {
    let (_t, mut app) = setup();
    app.probe = Box::new(Fake([(42, Probe::Alive { created: 777 })].into()));
    add(&app, &launch("bbbbbbbbbbbbbbb1", AgentId::CODEX, Some("s"), LaunchState::Running, Some(42)));
    app.on_key(key(KeyCode::Char('6')));
    app.on_key(key(KeyCode::Char('x')));
    assert!(app.status.contains("never stops"), "{}", app.status);
    assert_eq!(app.active.len(), 1, "running record untouched");
    let s = render(&mut app, 120, 35);
    assert!(!s.to_lowercase().contains("kill") && !s.to_lowercase().contains("terminate session"));
    // Once the process is gone the record may be forgotten.
    app.probe = Box::new(Fake(HashMap::new()));
    app.on_key(key(KeyCode::Char('r')));
    app.on_key(key(KeyCode::Char('x')));
    // Forgetting is destructive for the record, so it asks first; declining changes nothing.
    assert!(render(&mut app, 120, 35).contains("Forget this finished launch record"));
    app.on_key(key(KeyCode::Esc));
    assert_eq!(app.active.len(), 1, "declined confirmation keeps the record");
    app.on_key(key(KeyCode::Char('x')));
    app.on_key(key(KeyCode::Char('y')));
    assert!(app.active.is_empty());
}

#[test]
fn resuming_a_verified_live_session_warns_instead_of_launching() {
    let (_t, mut app) = setup();
    let sel = app.selected().cloned().expect("a session is selected");
    app.probe = Box::new(Fake([(42, Probe::Alive { created: 777 })].into()));
    add(&app, &launch("ccccccccccccccc1", sel.agent, Some(&sel.native_id), LaunchState::Running, Some(42)));
    app.on_key(key(KeyCode::Enter));
    assert!(matches!(app.dialog, Some(Dialog::ActiveWarn { .. })), "duplicate launch needs confirmation");
    let s = render(&mut app, 120, 35);
    assert!(s.contains("Already running") && s.contains("already Running"), "{s}");
    app.on_key(key(KeyCode::Esc));
    assert!(app.dialog.is_none(), "cancel closes the warning without launching");
    // A stale record (process gone) must not block.
    app.probe = Box::new(Fake(HashMap::new()));
    let reg = Registry::open(&app.paths).unwrap();
    let live = reg.live_for_session(&*app.probe, sel.agent, &sel.native_id, now_secs()).unwrap();
    assert!(live.is_empty(), "stale PID record is not live");
}

fn open_workspaces(app: &mut App) {
    app.on_key(key(KeyCode::Char('7')));
    assert_eq!(app.view, View::Workspaces);
}

#[test]
fn workspace_create_edit_rename_duplicate_delete_and_restore() {
    let (_t, mut app) = setup();
    open_workspaces(&mut app);
    let s = render(&mut app, 120, 35);
    assert!(s.contains("No saved workspaces"), "{s}");
    app.on_key(key(KeyCode::Char('n')));
    assert!(matches!(app.dialog, Some(Dialog::WsEdit { is_new: true, .. })));
    let s = render(&mut app, 120, 35);
    assert!(s.contains("New workspace") && s.contains("Layout"), "{s}");
    app.on_key(key(KeyCode::Enter)); // edit name
    for _ in 0..30 {
        app.on_key(key(KeyCode::Backspace));
    }
    typed(&mut app, "Alpha");
    app.on_key(key(KeyCode::Enter));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Char(' '))); // layout -> stacked
    app.on_key(key(KeyCode::Char('s')));
    assert!(app.dialog.is_none(), "saved");
    assert_eq!(app.workspaces.items.len(), 1);
    assert_eq!(app.workspaces.items[0].name, "Alpha");
    assert_eq!(app.workspaces.items[0].layout, Layout::Stacked);
    let s = render(&mut app, 120, 35);
    assert!(s.contains("Alpha") && s.contains("stacked"), "{s}");

    app.on_key(key(KeyCode::Char('r')));
    for _ in 0..10 {
        app.on_key(key(KeyCode::Backspace));
    }
    typed(&mut app, "Beta");
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.workspaces.items[0].name, "Beta");

    app.on_key(key(KeyCode::Char('d')));
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.workspaces.items.len(), 2);

    // Restart: a new store over the same file sees both.
    let again = WorkspaceStore::load(&WorkspaceStore::path_for(&app.paths));
    assert_eq!(again.items.len(), 2);

    app.on_key(key(KeyCode::Char('x')));
    let s = render(&mut app, 120, 35);
    assert!(s.contains("saved entry") && s.contains("Delete saved workspace"), "{s}");
    app.on_key(key(KeyCode::Esc));
    assert_eq!(app.workspaces.items.len(), 2, "cancel keeps it");
    app.on_key(key(KeyCode::Char('x')));
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.workspaces.items.len(), 1);
    for (w, h) in SIZES {
        let _ = render(&mut app, w, h);
    }
}

#[test]
fn save_selected_session_as_workspace() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Char('+')));
    app.on_key(key(KeyCode::Tab));
    app.on_key(key(KeyCode::Char('+')));
    app.on_key(key(KeyCode::Char('S')));
    assert!(matches!(app.dialog, Some(Dialog::WsName { .. })));
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.workspaces.items.len(), 1);
    let w = &app.workspaces.items[0];
    assert!(w.entries.len() == 2 && w.entries.iter().all(|e| e.session.is_some()), "{w:?}");
}

#[test]
fn workspace_with_missing_session_or_directory_is_never_launched_silently() {
    let (_t, mut app) = setup();
    let ok_dir = app.cwd.to_string_lossy().into_owned();
    let missing = Entry {
        session: Some("00000000-dead-beef-0000-000000000000".into()),
        ..Entry::new_session(agentterm::domain::AgentId::CODEX, &ok_dir)
    };
    let gone_dir = Entry::new_session(agentterm::domain::AgentId::CLAUDE, r"Z:\definitely\not\here");
    app.workspaces.add(Workspace::new("broken", vec![missing, gone_dir])).unwrap();
    open_workspaces(&mut app);
    app.on_key(key(KeyCode::Enter));
    assert!(matches!(app.dialog, Some(Dialog::WsEdit { is_new: false, .. })), "unresolved slots open the editor");
    assert!(app.status_is_error && app.status.contains("Resolve"), "{}", app.status);
    let s = render(&mut app, 120, 35);
    assert!(s.contains("not in the index"), "missing session explained\n{s}");
    assert!(s.contains("does not exist"), "missing directory explained\n{s}");
    // Explicit resolution: switch the Codex entry to a new session; the Claude directory still blocks.
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Char('n')));
    let s = render(&mut app, 120, 35);
    assert!(
        s.contains("Codex: new session"),
        "slot switched to a new session
{s}"
    );
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Char('l')));
    assert!(app.status.contains("Claude: directory"), "launch refused: {}", app.status);
}

#[test]
fn workspace_corrupt_file_is_reported_not_fatal() {
    let (_t, app) = setup();
    let p = WorkspaceStore::path_for(&app.paths);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, b"{ broken").unwrap();
    drop(app);
    let s = WorkspaceStore::load(&p);
    assert!(s.items.is_empty() && s.warning.is_some());
}

#[test]
fn stacked_layout_uses_horizontal_split_and_ids_reach_the_wrapper() {
    let calls = [
        AgentCall {
            launch_id: Some("0123456789abcdef".into()),
            agent: AgentId::CODEX,
            dir: PathBuf::from(r"C:\a"),
            session: None,
            profile: None,
        },
        AgentCall {
            launch_id: Some("fedcba9876543210".into()),
            agent: AgentId::CLAUDE,
            dir: PathBuf::from(r"C:\b"),
            session: Some("id1".into()),
            profile: None,
        },
    ];
    let args = |l| -> Vec<String> {
        wt_arguments_with(Path::new(r"C:\x\agentterm.exe"), &calls, false, l).iter().map(|s| s.to_string_lossy().into_owned()).collect()
    };
    assert!(args(Layout::Side).contains(&"-V".to_string()));
    assert!(args(Layout::Stacked).contains(&"-H".to_string()) && !args(Layout::Stacked).contains(&"-V".to_string()));
    assert!(args(Layout::Side).contains(&"--launch-id=fedcba9876543210".to_string()));
}

#[test]
fn profile_dialog_blocks_incompatible_choices_and_shows_no_secrets() {
    let (_t, mut app) = setup_cfg(|c| {
        c.profiles.insert(
            "codex_alt".into(),
            ProfileConfig { agent: "codex".into(), label: Some("Alt login".into()), config_dir: Some(PathBuf::from(r"D:\alt-codex")) },
        );
    });
    app.profiles = app.adapters.iter().flat_map(|a| a.discover_profiles()).collect();
    app.on_key(key(KeyCode::Char('p')));
    assert!(matches!(app.dialog, Some(Dialog::Profiles { .. })));
    let s = render(&mut app, 120, 35);
    assert!(s.contains("Resume with profile") && s.contains("codex_default"), "{s}");
    assert!(s.contains("Alt login") && s.contains("config root"), "{s}");
    app.on_key(key(KeyCode::Down)); // Alt login for a session owned by codex_default
    let s = render(&mut app, 120, 35);
    assert!(s.contains("blocked"), "different config root is blocked\n{s}");
    app.on_key(key(KeyCode::Enter));
    assert!(app.status_is_error && app.status.contains("Not launched"), "{}", app.status);
    assert!(matches!(app.dialog, Some(Dialog::Profiles { .. })), "dialog stays open after a blocked choice");
    for (w, h) in SIZES {
        let _ = render(&mut app, w, h);
    }
}

#[test]
fn new_session_dialog_cycles_configured_profiles_with_f2() {
    let (_t, mut app) = setup_cfg(|c| {
        c.profiles.insert(
            "codex_alt".into(),
            ProfileConfig { agent: "codex".into(), label: None, config_dir: Some(PathBuf::from(r"D:\alt-codex")) },
        );
    });
    app.profiles = app.adapters.iter().flat_map(|a| a.discover_profiles()).collect();
    app.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
    let mut seen = Vec::new();
    for _ in 0..6 {
        app.on_key(key(KeyCode::F(2)));
        let Some(Dialog::NewSession { profile, .. }) = &app.dialog else { panic!("dialog") };
        let Some(p) = profile.clone() else { break };
        assert!(render(&mut app, 120, 35).contains(&p));
        seen.push(p);
    }
    assert!(seen.contains(&"codex_alt".to_string()), "{seen:?}");
    let Some(Dialog::NewSession { profile, .. }) = &app.dialog else { panic!("dialog") };
    assert!(profile.is_none(), "cycles back to the default login");
}

#[test]
fn sync_status_is_text_and_p_toggles_pause() {
    let (_t, mut app) = setup();
    for (state, word) in [
        (SyncState::Live, "Live"),
        (SyncState::Updating, "Updating"),
        (SyncState::Paused, "Paused"),
        (SyncState::Unavailable("x".into()), "Watcher unavailable"),
        (SyncState::Failed("x".into()), "Refresh failed"),
    ] {
        app.sync_state = state;
        let s = render(&mut app, 120, 35);
        assert!(s.lines().next().unwrap().contains(word), "{word}\n{s}");
    }
    app.sync_state = SyncState::Off;
    app.on_key(key(KeyCode::Char('P')));
    assert!(app.status.contains("not running"), "{}", app.status);
}

#[test]
fn live_updates_keep_selection_search_and_dialogs() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Char('3')));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Down));
    let before = app.selected().map(|s| s.internal_id.clone());
    app.on_key(key(KeyCode::Char('i')));
    assert!(matches!(app.dialog, Some(Dialog::Details)));
    app.on_msg(agentterm::tui::app::Msg::Sync(SyncState::Updated { indexed: 1, removed: 0 }));
    assert!(matches!(app.dialog, Some(Dialog::Details)), "an update never closes a dialog");
    assert_eq!(app.selected().map(|s| s.internal_id.clone()), before, "selection survives the reload");
    app.on_key(key(KeyCode::Esc));
    app.on_key(key(KeyCode::Char('/')));
    typed(&mut app, "claude");
    app.on_msg(agentterm::tui::app::Msg::Sync(SyncState::Updated { indexed: 1, removed: 0 }));
    assert_eq!(app.search, "claude");
    assert_eq!(app.panes[0].rows.len(), 1, "filter still applied after the update");
}

#[test]
fn every_theme_and_color_mode_renders_the_new_views_and_dialogs() {
    for (theme, mode) in
        [("agentterm-dark", "truecolor"), ("midnight", "ansi256"), ("dracula", "ansi16"), ("nord", "truecolor"), ("light", "none")]
    {
        let (_t, mut app) = setup_cfg(|c| {
            c.ui.theme = theme.into();
            c.ui.color_mode = mode.into();
        });
        app.probe = Box::new(Fake(HashMap::new()));
        add(&app, &launch("dddddddddddddd01", AgentId::CLAUDE, None, LaunchState::Running, Some(9)));
        app.workspaces.add(Workspace::new("W", vec![Entry::new_session(agentterm::domain::AgentId::CODEX, ".")])).unwrap();
        for key_ in ['6', '7'] {
            app.on_key(key(KeyCode::Char(key_)));
            for (w, h) in SIZES {
                let s = render(&mut app, w, h);
                assert!(!s.is_empty(), "{theme}/{mode} {w}x{h}");
            }
        }
        app.on_key(key(KeyCode::Char('e')));
        assert!(!render(&mut app, 100, 30).is_empty());
    }
}
