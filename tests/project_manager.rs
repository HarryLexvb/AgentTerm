//! Project manager actions in the Projects view: favorites, aliases, project-scoped launches.
mod common;
use agentterm::tui::app::{Dialog, View};
use common::*;
use ratatui::crossterm::event::KeyCode;

#[test]
fn favorite_and_alias_persist_separately_from_the_project() {
    let (t, mut app) = setup();
    app.on_key(key(KeyCode::Char('4'))); // Projects
    assert_eq!(app.view, View::Projects);
    assert!(!app.projects.is_empty());
    let dir = app.projects[0].directory.clone();
    app.on_key(key(KeyCode::Char('f')));
    assert!(app.projects[0].name.starts_with("* "), "{}", app.projects[0].name);
    app.on_key(key(KeyCode::Char('a')));
    assert!(matches!(app.dialog, Some(Dialog::ProjectAlias { .. })));
    for c in "My Proj".chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
    app.on_key(key(KeyCode::Enter));
    assert!(app.projects[0].name.contains("My Proj"), "{}", app.projects[0].name);
    let s = render(&mut app, 120, 35);
    assert!(s.contains("My Proj"), "{s}");
    // Stored in AgentTerm's data directory, never inside the project.
    let file = agentterm::projects::ProjectStore::path_for(&app.paths);
    assert!(file.is_file());
    assert!(std::fs::read_dir(&dir).unwrap().next().is_none(), "the project folder is untouched");
    // Survives a fresh load (restart).
    let again = agentterm::projects::ProjectStore::load(&file);
    let m = again.get(&dir).expect("metadata persisted");
    assert!(m.favorite && m.alias.as_deref() == Some("My Proj"));
    // Windows path identity: a different spelling of the same folder resolves to the same entry.
    #[cfg(windows)]
    {
        let alt = std::path::PathBuf::from(dir.to_string_lossy().to_uppercase().replace(std::path::MAIN_SEPARATOR, "/") + "/");
        assert!(again.get(&alt).is_some(), "case/separator-insensitive on Windows");
    }
    // Toggling off removes the entry's favorite flag again.
    app.on_key(key(KeyCode::Char('f')));
    assert!(!app.projects[0].name.starts_with("* "));
    drop(t);
}

#[test]
fn new_session_and_workspace_launched_from_a_project_start_in_that_project() {
    let (_t, mut app) = setup();
    app.on_key(key(KeyCode::Char('4')));
    let dir = app.projects[0].directory.to_string_lossy().into_owned();
    app.on_key(key(KeyCode::Char('n')));
    match &app.dialog {
        Some(Dialog::NewSession { dir: d, .. }) => assert_eq!(*d, dir),
        _ => panic!("new-session dialog expected"),
    }
    app.dialog = None;
    app.on_key(key(KeyCode::Char('w')));
    match &app.dialog {
        Some(Dialog::Staging) => {}
        _ => panic!("the workspace selection dialog is expected"),
    }
}

#[test]
fn projects_with_saved_workspaces_are_associated_by_directory() {
    use agentterm::workspaces::{Entry, Workspace};
    let ws = Workspace::new("w", vec![Entry::new_session(agentterm::domain::AgentId::CODEX, r"C:\Work\App")]);
    let items = vec![ws];
    #[cfg(windows)]
    assert_eq!(agentterm::projects::workspaces_in(std::path::Path::new("c:/work/app/"), &items).len(), 1);
    assert!(agentterm::projects::workspaces_in(std::path::Path::new(r"C:\Other"), &items).is_empty());
}
