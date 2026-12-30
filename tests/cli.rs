//! Quick-launch and export commands through the real binary, against an isolated home and stand-in executables.
//! Nothing here starts a real agent: every launch uses `--dry-run`.
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const ID: &str = "11111111-0000-4000-8000-000000000001";

struct Env {
    _t: tempfile::TempDir,
    home: PathBuf,
    root: PathBuf,
}

fn json_path(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn write_session(root: &Path, dir: &str, id: &str, cwd: &Path, text: &str) -> PathBuf {
    let d = root.join("codex").join(dir);
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join(format!("rollout-x-{id}.jsonl"));
    std::fs::write(
        &p,
        format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":\"{}\",\"timestamp\":\"2026-12-01T10:00:00Z\"}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"{text}\"}}]}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":\"reply to {text}\"}}]}}}}\n",
            json_path(cwd)
        ),
    )
    .unwrap();
    p
}

fn env() -> Env {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let proj = root.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::create_dir_all(root.join("claude/projects")).unwrap();
    write_session(&root, "sessions/2026/12", ID, &proj, "hello cli");
    let codex_exe = root.join("fake-codex.cmd");
    let claude_exe = root.join("fake-claude.cmd");
    std::fs::write(&codex_exe, "@echo off\r\n").unwrap();
    std::fs::write(&claude_exe, "@echo off\r\n").unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[agents.codex]\nexecutable = '{}'\nhome = '{}'\n[agents.claude]\nexecutable = '{}'\nhome = '{}'\n",
            codex_exe.display(),
            root.join("codex").display(),
            claude_exe.display(),
            root.join("claude").display()
        ),
    )
    .unwrap();
    Env { _t: t, home, root }
}

fn run(e: &Env, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_agentterm"))
        .env("AGENTTERM_HOME", &e.home)
        .env_remove("CODEX_HOME")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("WT_SESSION")
        .env("AGENTTERM_TEST_PROCESSES", "explorer.exe")
        .args(args)
        .output()
        .unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}
fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn last_resumes_the_newest_safe_session_and_never_substitutes_another() {
    let e = env();
    let o = run(&e, &["last", "codex", "--dry-run"]);
    assert!(o.status.success(), "{} {}", out(&o), err(&o));
    assert!(out(&o).contains("fake-codex") && out(&o).contains(ID), "{}", out(&o));
    // A newer archived session is never resumable by the agent: the command explains and fails.
    let p = write_session(&e.root, "archived_sessions", "99999999-0000-4000-8000-000000000099", &e.root.join("proj"), "archived newest");
    std::fs::File::options()
        .write(true)
        .open(&p)
        .unwrap()
        .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(3600))
        .unwrap();
    assert!(run(&e, &["refresh"]).status.success());
    let o = run(&e, &["last", "codex", "--dry-run"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(err(&o).contains("No other session was chosen") && err(&o).to_lowercase().contains("archived"), "{}", err(&o));
    assert!(!out(&o).contains(ID), "the older session must not be launched instead");
}

#[test]
fn last_reports_when_an_agent_has_no_sessions() {
    let e = env();
    let o = run(&e, &["last", "claude", "--dry-run"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(err(&o).contains("no indexed Claude session"), "{}", err(&o));
    let o = run(&e, &["last", "gemini", "--dry-run"]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn workspace_list_and_open_use_the_validated_pipeline() {
    use agentterm::workspaces::{Entry, Workspace, WorkspaceStore};
    let e = env();
    let o = run(&e, &["workspace", "list"]);
    assert!(out(&o).contains("no saved workspaces"), "{}", out(&o));
    let paths = agentterm::platform::AppPaths { config_file: e.home.join("config.toml"), data_dir: e.home.join("data") };
    let mut store = WorkspaceStore::load(&WorkspaceStore::path_for(&paths));
    let dir = e.root.join("proj").to_string_lossy().into_owned();
    let entry = |session: Option<&str>, dir: String| Entry {
        agent: agentterm::domain::AgentId::CODEX,
        session: session.map(str::to_string),
        dir,
        profile: None,
        provider: None,
        model: None,
    };
    store.add(Workspace::new("Daily Work", vec![entry(Some(ID), dir.clone())])).unwrap();
    store.add(Workspace::new("daily work", vec![entry(None, dir)])).unwrap();
    let o = run(&e, &["workspace", "list"]);
    assert!(out(&o).matches("Daily Work").count() + out(&o).matches("daily work").count() == 2, "{}", out(&o));
    // Two workspaces differ only by case: the name is ambiguous and nothing is chosen for the user.
    let o = run(&e, &["workspace", "open", "DAILY WORK", "--dry-run"]);
    assert_eq!(o.status.code(), Some(2), "{} {}", out(&o), err(&o));
    // The id is unambiguous.
    let id = out(&run(&e, &["workspace", "list"])).lines().next().unwrap().split_whitespace().next().unwrap().to_string();
    let o = run(&e, &["workspace", "open", &id, "--dry-run"]);
    assert!(o.status.success(), "{} {}", out(&o), err(&o));
    assert!(out(&o).starts_with("wt ") && out(&o).contains("__run"), "{}", out(&o));
    let o = run(&e, &["workspace", "open", "missing", "--dry-run"]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn export_writes_visible_text_and_never_overwrites() {
    let e = env();
    run(&e, &["refresh"]);
    let dest = e.root.join("conversation.json");
    let o = run(&e, &["export", ID, "--format", "json", "--out", &dest.to_string_lossy()]);
    assert!(o.status.success(), "{} {}", out(&o), err(&o));
    assert!(
        err(&o).to_lowercase().contains("secrets") || err(&o).to_lowercase().contains("private"),
        "confidentiality warning: {}",
        err(&o)
    );
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&dest).unwrap()).unwrap();
    assert_eq!(v["messages"][0]["text"], "hello cli");
    assert_eq!(v["messages"][1]["role"], "assistant");
    let before = std::fs::read(&dest).unwrap();
    let o = run(&e, &["export", ID, "--out", &dest.to_string_lossy()]);
    assert_eq!(o.status.code(), Some(2));
    assert!(err(&o).contains("already exists"), "{}", err(&o));
    assert_eq!(std::fs::read(&dest).unwrap(), before);
    // metadata_only forbids reading message text at all.
    let cfg = std::fs::read_to_string(e.home.join("config.toml")).unwrap();
    std::fs::write(e.home.join("config.toml"), format!("metadata_only = true\n{cfg}")).unwrap();
    let o = run(&e, &["export", ID, "--out", &e.root.join("x.md").to_string_lossy()]);
    assert_eq!(o.status.code(), Some(2));
    assert!(err(&o).contains("metadata_only") && !e.root.join("x.md").exists(), "{}", err(&o));
}

#[test]
fn delete_history_previews_by_default_guards_recent_files_and_requires_typed_bulk_confirmation() {
    let e = env();
    let file = e.root.join("codex/sessions/2026/12").join(format!("rollout-x-{ID}.jsonl"));
    // Written seconds ago: treated as possibly active, so even --yes deletes nothing.
    let o = run(&e, &["delete-history", "--id", ID, "--yes"]);
    assert!(out(&o).contains("modified in the last 5 minutes") && file.is_file(), "{} {}", out(&o), err(&o));
    // Age it. A bulk scope needs the typed phrase; a wrong one deletes nothing.
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(7200))
        .unwrap();
    let o = run(&e, &["delete-history", "--id", ID]);
    assert!(
        o.status.success() && out(&o).contains("Preview only") && file.is_file(),
        "preview never deletes
{}",
        out(&o)
    );
    let o = run(&e, &["delete-history", "--agent", "codex", "--yes", "--confirm", "delete 1"]);
    assert!(!o.status.success() && err(&o).contains("DELETE 1") && file.is_file(), "{} {}", out(&o), err(&o));
    let o = run(&e, &["delete-history", "--agent", "codex", "--yes", "--confirm", "DELETE 1"]);
    assert!(o.status.success() && out(&o).contains("Deleted 1") && !file.exists(), "{} {}", out(&o), err(&o));
    assert!(e.home.join("data/trash").is_dir(), "quarantined, not erased");
    // Conflicting scopes are refused.
    let o = run(&e, &["delete-history", "--agent", "codex", "--id", ID]);
    assert!(!o.status.success());
}
