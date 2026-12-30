//! Agent discovery, dynamic agent configuration and the Agents view. Stand-in `.cmd` executables only (Windows);
//! nothing here starts a real agent or reads real histories.
#![cfg(windows)]
mod common;
use agentterm::agents::Capability;
use agentterm::config::Config;
use agentterm::discovery::{
    AgentPrefs, AgentReport, CATALOG, Descriptor, Functional, Inputs, Install, Limits, ProbeOutcome, SearchEnv, Source, VersionCache,
    discover, probe, resolve, validate_catalog,
};
use agentterm::domain::AgentId;
use agentterm::tui::app::{Action, Dialog, Hit, Msg, View};
use common::{key, pump, render, setup_rx};
use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

fn standin(dir: &Path, name: &str, body: &str) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let p = dir.join(format!("{name}.cmd"));
    fs::write(&p, format!("@echo off\r\n{body}\r\n")).unwrap();
    p
}

fn env_for(dir: &Path) -> SearchEnv {
    SearchEnv { path: Some(dir.as_os_str().to_owned()), appdata: None }
}

fn fast() -> Limits {
    Limits { timeout: Duration::from_millis(1500), max_output: 256, workers: 4 }
}

fn prefs_all(_: AgentId) -> AgentPrefs {
    AgentPrefs { executable: None, enabled: true }
}

fn run(
    dir: &Path,
    previous: &[AgentReport],
    cache: &VersionCache,
    functional: &[(AgentId, &'static [Capability])],
) -> (Vec<AgentReport>, VersionCache) {
    let inp = Inputs {
        catalog: CATALOG,
        prefs: &prefs_all,
        functional: Functional(functional),
        env: env_for(dir),
        limits: fast(),
        previous,
        now: 1000,
    };
    discover(&inp, cache, &AtomicBool::new(false))
}

fn get<'a>(r: &'a [AgentReport], id: &str) -> &'a AgentReport {
    r.iter().find(|x| x.id.as_str() == id).unwrap()
}

#[test]
fn catalog_is_valid_complete_and_rejects_unsafe_entries() {
    validate_catalog(CATALOG).unwrap();
    let ids: Vec<&str> = CATALOG.iter().map(|d| d.id).collect();
    assert_eq!(ids, ["codex", "claude", "gemini", "opencode", "copilot", "qwen", "aider", "ollama"]);
    let ok = CATALOG[2];
    let bad = |d: Descriptor| assert!(validate_catalog(&[d]).is_err(), "{d:?}");
    bad(Descriptor { id: "Bad Id", ..ok });
    bad(Descriptor { executables: &["..\\evil"], ..ok });
    bad(Descriptor { executables: &["a.b"], ..ok });
    bad(Descriptor { version_args: &["version && calc"], ..ok });
    bad(Descriptor { version_args: &["login"], ..ok });
    assert!(validate_catalog(&[ok, ok]).is_err(), "duplicate ids");
}

#[test]
fn resolution_uses_path_configured_and_npm_locations_only() {
    let t = tempfile::tempdir().unwrap();
    let (bin, other, appdata) = (t.path().join("bin"), t.path().join("other"), t.path().join("appdata"));
    standin(&bin, "gemini", "echo gemini 1.0.0");
    let g = *CATALOG.iter().find(|d| d.id == "gemini").unwrap();
    assert_eq!(resolve(&g, None, &env_for(&bin)).unwrap().1, Source::Path);
    assert!(resolve(&g, None, &env_for(&other)).is_none(), "missing install");
    // Relative PATH entries are ignored.
    assert!(resolve(&g, None, &SearchEnv { path: Some(".".into()), appdata: None }).is_none());
    // The documented npm global directory counts for npm-distributed tools.
    standin(&appdata.join("npm"), "qwen", "echo 1.0");
    let q = *CATALOG.iter().find(|d| d.id == "qwen").unwrap();
    let env = SearchEnv { path: Some(other.as_os_str().to_owned()), appdata: Some(appdata.clone()) };
    assert_eq!(resolve(&q, None, &env).unwrap().1, Source::KnownDir);
    // Ollama is not an npm tool: the npm directory is not searched for it.
    standin(&appdata.join("npm"), "ollama", "echo 1.0");
    assert!(resolve(CATALOG.iter().find(|d| d.id == "ollama").unwrap(), None, &env).is_none());
    // An explicit override wins and never falls back to PATH when it is wrong.
    let custom = standin(&other, "my-gemini", "echo 9.9.9");
    let (p, s) = resolve(&g, Some(&custom), &env_for(&bin)).unwrap();
    assert_eq!((p, s), (custom, Source::Configured));
    assert!(resolve(&g, Some(&other.join("nope.cmd")), &env_for(&bin)).is_none());
}

#[test]
fn version_probe_is_bounded_and_isolated() {
    let t = tempfile::tempdir().unwrap();
    let l = fast();
    let ok = standin(t.path(), "ok", "echo tool 1.2.3");
    assert_eq!(probe(&ok, &["--version"], &l), ProbeOutcome::Version("tool 1.2.3".into()));
    let none = standin(t.path(), "none", "echo hello");
    assert!(matches!(probe(&none, &["--version"], &l), ProbeOutcome::NoVersion(_)));
    let bad = standin(t.path(), "bad", "echo 1.0\r\nexit /b 3");
    assert!(matches!(probe(&bad, &["--version"], &l), ProbeOutcome::NoVersion(m) if m.contains('3')));
    assert!(matches!(probe(&t.path().join("missing.exe"), &["--version"], &l), ProbeOutcome::Failed(_)));
    // Huge output is capped (the first line still wins) and control characters are stripped.
    let big = standin(t.path(), "big", "for /l %%i in (1,1,400) do @echo 7.7.7 line %%i");
    match probe(&big, &["--version"], &l) {
        ProbeOutcome::Version(v) => assert!(v.starts_with("7.7.7") && v.len() <= 60, "{v}"),
        o => panic!("{o:?}"),
    }
    // A hanging tool times out without blocking longer than the limit (the stand-in's ping ends by itself in ~4 s).
    let hang = standin(t.path(), "hang", "ping -n 5 127.0.0.1 >nul\r\necho 1.0");
    let start = Instant::now();
    let r = probe(&hang, &["--version"], &Limits { timeout: Duration::from_millis(400), ..l });
    assert!(matches!(&r, ProbeOutcome::Failed(m) if m.contains("timed out")), "{r:?}");
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
}

#[test]
fn discovery_reports_each_tool_independently_and_never_grants_capabilities() {
    let t = tempfile::tempdir().unwrap();
    let bin = t.path().join("bin");
    standin(&bin, "gemini", "echo gemini 0.9.1");
    standin(&bin, "aider", "echo not-a-version");
    standin(&bin, "qwen", "ping -n 6 127.0.0.1 >nul\r\necho 1.0");
    let functional: [(AgentId, &'static [Capability]); 1] = [(AgentId::CODEX, Capability::FULL)];
    let start = Instant::now();
    let (r, _) = run(&bin, &[], &VersionCache::default(), &functional);
    assert!(start.elapsed() < Duration::from_secs(4), "the hanging probe is bounded: {:?}", start.elapsed());
    assert_eq!(r.len(), CATALOG.len());
    let g = get(&r, "gemini");
    assert_eq!((g.install.clone(), g.version.as_deref()), (Install::Detected, Some("gemini 0.9.1")));
    assert!(!g.functional && g.capabilities.is_empty(), "discovery only: no capabilities");
    assert!(matches!(get(&r, "aider").install, Install::Incompatible(_)));
    assert!(matches!(get(&r, "qwen").install, Install::Unavailable(_)));
    assert_eq!(get(&r, "ollama").install, Install::NotFound);
    assert!(get(&r, "ollama").errors.is_empty(), "a missing tool is not an error");
    // Codex is not installed here but still reports its functional adapter and capabilities.
    let c = get(&r, "codex");
    assert_eq!(c.install, Install::NotFound);
    assert!(c.functional && c.capabilities.contains(&Capability::DeleteSession));
}

#[test]
fn unchanged_installs_are_not_probed_again_and_refresh_sees_installs_and_removals() {
    let t = tempfile::tempdir().unwrap();
    let bin = t.path().join("bin");
    let log = t.path().join("runs.log");
    standin(&bin, "ollama", &format!("echo run>>\"{}\"\r\necho ollama version 0.3.0", log.display()));
    let (r1, cache) = run(&bin, &[], &VersionCache::default(), &[]);
    assert_eq!(get(&r1, "ollama").last_ok, Some(1000));
    let (r2, cache) = run(&bin, &r1, &cache, &[]);
    assert_eq!(get(&r2, "ollama").version.as_deref(), Some("ollama version 0.3.0"));
    assert_eq!(fs::read_to_string(&log).unwrap().lines().count(), 1, "second refresh used the cache");
    // A new tool appears.
    standin(&bin, "gemini", "echo 1.1.1");
    let (r3, cache) = run(&bin, &r2, &cache, &[]);
    assert_eq!(get(&r3, "gemini").install, Install::Detected);
    // A tool is removed: it becomes Not found but remembers when it was last detected.
    fs::remove_file(bin.join("ollama.cmd")).unwrap();
    let (r4, _) = run(&bin, &r3, &cache, &[]);
    assert_eq!(get(&r4, "ollama").install, Install::NotFound);
    assert_eq!(get(&r4, "ollama").last_ok, Some(1000));
}

#[test]
fn cancellation_stops_new_probes_and_keeps_previous_results() {
    let t = tempfile::tempdir().unwrap();
    let bin = t.path().join("bin");
    standin(&bin, "gemini", "echo 1.0");
    let (before, _) = run(&bin, &[], &VersionCache::default(), &[]);
    let inp = Inputs {
        catalog: CATALOG,
        prefs: &prefs_all,
        functional: Functional(&[]),
        env: env_for(&bin),
        limits: fast(),
        previous: &before,
        now: 2000,
    };
    let (after, _) = discover(&inp, &VersionCache::default(), &AtomicBool::new(true));
    assert_eq!(get(&after, "gemini").last_ok, Some(1000), "cancelled run keeps the earlier report");
}

#[test]
fn legacy_and_dynamic_agent_configuration_round_trips_and_preserves_unknowns() {
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("config.toml");
    let text = "# my settings\n[ui]\ntheme = \"agentterm-dark\"\n\n[agents.codex]\nhome = 'C:\\x'\n\n[agents.gemini]\nenabled = false\nexecutable = 'C:\\g.cmd'\n\n[agents.futuretool]\nenabled = true\n";
    fs::write(&file, text).unwrap();
    let cfg = Config::load(&file).unwrap();
    assert!(cfg.agent_enabled(AgentId::CODEX));
    assert!(!cfg.agent_enabled(AgentId::new("gemini").unwrap()));
    assert!(cfg.agent_enabled(AgentId::new("futuretool").unwrap()), "config of an unavailable integration is kept");
    // Saving one agent's setting keeps comments, other tables and unknown agents byte for byte.
    let c2 = agentterm::settings::save_agent_enabled(&file, AgentId::CLAUDE, false).unwrap();
    assert!(!c2.agent_enabled(AgentId::CLAUDE));
    let saved = fs::read_to_string(&file).unwrap();
    for keep in ["# my settings", "home = 'C:\\x'", "[agents.gemini]", "executable = 'C:\\g.cmd'", "[agents.futuretool]"] {
        assert!(saved.contains(keep), "{keep} lost:\n{saved}");
    }
    assert!(saved.contains("[agents.claude]") && saved.contains("enabled = false"));
    // Enable/disable persistence across a reload.
    let c3 = agentterm::settings::save_agent_enabled(&file, AgentId::new("gemini").unwrap(), true).unwrap();
    assert!(c3.agent_enabled(AgentId::new("gemini").unwrap()));
    assert!(Config::load(&file).unwrap().agent_enabled(AgentId::new("gemini").unwrap()));
    // Invalid identifiers are rejected, and an invalid file is left untouched.
    assert!(Config::parse("[agents.\"Bad Id\"]\nenabled = true\n").is_err());
    assert!(Config::parse("[agents.codex]\nbogus = 1\n").is_err());
    let broken = t.path().join("broken.toml");
    fs::write(&broken, "[agents\n").unwrap();
    assert!(agentterm::settings::save_agent_enabled(&broken, AgentId::CODEX, false).is_err());
    assert_eq!(fs::read_to_string(&broken).unwrap(), "[agents\n");
    // Executable paths must exist; clearing is allowed.
    assert!(agentterm::settings::save_agent_executable(&file, AgentId::CODEX, "C:\\definitely\\missing.exe").is_err());
    let exe = standin(t.path(), "tool", "echo 1");
    let c4 = agentterm::settings::save_agent_executable(&file, AgentId::CODEX, &exe.display().to_string()).unwrap();
    assert_eq!(c4.agent_executable(AgentId::CODEX), Some(exe));
    assert_eq!(agentterm::settings::save_agent_executable(&file, AgentId::CODEX, "").unwrap().agent_executable(AgentId::CODEX), None);
}

fn click(app: &mut agentterm::tui::app::App, x: u16, y: u16) {
    app.on_mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: x, row: y, modifiers: KeyModifiers::NONE });
}

fn click_action(app: &mut agentterm::tui::app::App, a: Action) {
    let (r, _) = app.hits.iter().find(|(_, h)| *h == Hit::Action(a)).copied().unwrap_or_else(|| panic!("no button for {a:?}"));
    click(app, r.x + r.width / 2, r.y);
}

fn agents_app() -> (tempfile::TempDir, agentterm::tui::app::App, std::sync::mpsc::Receiver<Msg>) {
    let (t, mut app, rx) = setup_rx(|_| {});
    let bin = t.path().join("bin");
    standin(&bin, "gemini", "echo gemini 2.0.0");
    app.discovery_env = Some(env_for(&bin));
    (t, app, rx)
}

#[test]
fn the_agents_view_lists_recognized_tools_with_honest_status_at_every_size() {
    let (_t, mut app, rx) = agents_app();
    app.set_view(View::Agents); // first visit starts discovery in the background
    pump(&mut app, &rx, |a| !a.discovering && a.agents.iter().any(|r| r.install == Install::Detected));
    for (w, h) in [(200u16, 50u16), (120, 35), (80, 24), (60, 20), (40, 15), (30, 10), (20, 5), (200, 10), (80, 50)] {
        let s = render(&mut app, w, h);
        if w >= 40 && h >= 15 {
            assert!(s.contains("AGENTS"), "{w}x{h}\n{s}");
        }
        if w >= 120 {
            assert!(s.contains("Gemini CLI") && s.contains("Detected") && s.contains("Discovery only"), "{w}x{h}\n{s}");
            assert!(s.contains("[Refresh Agents]") && s.contains("[Disable]"), "{s}");
            assert!(s.contains("History adapter") && s.contains("30 sessions"), "Codex shows its indexed sessions\n{s}");
        }
    }
    let wide = render(&mut app, 120, 35);
    assert!(wide.contains("Ollama") && wide.contains("Not found"));
}

#[test]
fn agents_table_does_not_claim_history_for_launch_only_adapters() {
    let (_t, mut app, rx) = agents_app();
    app.set_view(View::Agents);
    pump(&mut app, &rx, |a| !a.discovering);
    let report = app.agents.iter_mut().find(|r| r.id.as_str() == "qwen").unwrap();
    report.functional = true;
    report.capabilities = vec![Capability::NewSession];
    let screen = render(&mut app, 140, 35);
    let row = screen.lines().find(|line| line.contains("Qwen Code")).unwrap();
    assert!(row.contains("Launch only"), "{row}");
    assert!(!row.contains("History adapter") && !row.contains("sessions"), "{row}");
}

#[test]
fn keyboard_and_mouse_reach_the_same_actions() {
    let (t, mut app, rx) = agents_app();
    app.set_view(View::Agents);
    pump(&mut app, &rx, |a| !a.discovering);
    let _ = render(&mut app, 140, 35);
    // Select Gemini by clicking its row.
    let idx = app.agents.iter().position(|r| r.id.as_str() == "gemini").unwrap();
    let (row, _) = app.hits.iter().find(|(_, h)| *h == Hit::Aux(idx)).copied().unwrap();
    click(&mut app, row.x + 2, row.y);
    assert_eq!(app.selected_agent().unwrap().id.as_str(), "gemini");
    // Details: key and button open the same dialog.
    app.on_key(key(KeyCode::Enter));
    assert!(
        matches!(&app.dialog, Some(Dialog::Info { text, .. }) if text.contains("discovery only") && text.contains("Authentication: unknown"))
    );
    app.on_key(key(KeyCode::Esc));
    let _ = render(&mut app, 140, 35);
    click_action(&mut app, Action::AgentDetails);
    assert!(matches!(app.dialog, Some(Dialog::Info { .. })));
    app.on_key(key(KeyCode::Esc));
    // Disable via key persists to AgentTerm's config only; enable via the button restores it.
    let g = AgentId::new("gemini").unwrap();
    app.on_key(key(KeyCode::Char('e')));
    assert!(!app.cfg.agent_enabled(g));
    assert!(fs::read_to_string(t.path().join("c.toml")).unwrap().contains("[agents.gemini]"));
    let _ = render(&mut app, 140, 35);
    click_action(&mut app, Action::AgentToggle);
    assert!(app.cfg.agent_enabled(g));
    // History is refused for discovery-only tools with an explanation, never a silent empty view.
    app.on_key(key(KeyCode::Char('h')));
    assert!(app.status_is_error && app.status.contains("discovery only"), "{}", app.status);
    assert_eq!(app.view, View::Agents);
    // History works for a functional adapter.
    let ci = app.agents.iter().position(|r| r.id == AgentId::CODEX).unwrap();
    app.aux_sel = ci;
    let _ = render(&mut app, 140, 35);
    click_action(&mut app, Action::AgentHistory);
    assert_eq!(app.view, View::Codex);
}

#[test]
fn disabling_an_agent_blocks_launching_it_but_keeps_its_history() {
    let (_t, mut app, rx) = agents_app();
    app.set_view(View::Agents);
    pump(&mut app, &rx, |a| !a.discovering);
    app.aux_sel = app.agents.iter().position(|r| r.id == AgentId::CLAUDE).unwrap();
    app.on_key(key(KeyCode::Char('e')));
    let call =
        agentterm::launch::AgentCall { agent: AgentId::CLAUDE, dir: PathBuf::from("."), session: None, profile: None, launch_id: None };
    let e = agentterm::launch::resolve_call(&app.adapters, &call).unwrap_err().to_string();
    assert!(e.contains("disabled in AgentTerm"), "{e}");
    assert!(app.store.count_for(AgentId::CLAUDE) > 0, "histories stay indexed");
    app.on_key(key(KeyCode::Char('e')));
    // Re-enabled: it either resolves (claude installed here) or fails for another reason, never "disabled".
    if let Err(e) = agentterm::launch::resolve_call(&app.adapters, &call) {
        assert!(!e.to_string().contains("disabled"), "re-enabled: {e}");
    }
}

#[test]
fn refresh_runs_once_at_a_time_and_f5_is_contextual() {
    let (_t, mut app, rx) = agents_app();
    app.set_view(View::Agents);
    pump(&mut app, &rx, |a| !a.discovering);
    app.on_key(key(KeyCode::F(5)));
    assert!(app.discovering, "F5 in the Agents view refreshes agents");
    assert!(!app.refreshing, "and does not re-index histories");
    app.on_key(key(KeyCode::F(5)));
    app.on_key(key(KeyCode::Char('r')));
    let mut results = 0;
    let end = Instant::now() + Duration::from_secs(15);
    while app.discovering && Instant::now() < end {
        while let Ok(m) = rx.try_recv() {
            results += matches!(m, Msg::Agents(..)) as usize;
            app.on_msg(m);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(300));
    while let Ok(m) = rx.try_recv() {
        results += matches!(m, Msg::Agents(..)) as usize;
    }
    assert_eq!(results, 1, "three refresh requests produced exactly one discovery run");
    // Outside the Agents view F5 still refreshes the history index.
    app.set_view(View::Dual);
    app.on_key(key(KeyCode::F(5)));
    assert!(app.refreshing && !app.discovering);
}

#[test]
fn an_explicit_executable_path_is_used_for_the_next_discovery() {
    let (t, mut app, rx) = agents_app();
    app.set_view(View::Agents);
    pump(&mut app, &rx, |a| !a.discovering);
    let custom = standin(&t.path().join("elsewhere"), "myollama", "echo ollama 7.7.7");
    app.aux_sel = app.agents.iter().position(|r| r.id.as_str() == "ollama").unwrap();
    app.on_key(key(KeyCode::Char('p')));
    assert!(matches!(app.dialog, Some(Dialog::AgentPath { .. })));
    for c in custom.display().to_string().chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
    app.on_key(key(KeyCode::Enter));
    pump(&mut app, &rx, |a| a.agents.iter().any(|r| r.id.as_str() == "ollama" && r.install == Install::Detected));
    let o = app.agents.iter().find(|r| r.id.as_str() == "ollama").unwrap();
    assert_eq!((o.version.as_deref(), o.source), (Some("ollama 7.7.7"), Some(Source::Configured)));
}

#[test]
fn existing_codex_and_claude_history_is_unaffected_by_the_agents_view() {
    let (_t, mut app, rx) = agents_app();
    app.set_view(View::Agents);
    pump(&mut app, &rx, |a| !a.discovering);
    app.set_view(View::Codex);
    let s = render(&mut app, 140, 35);
    assert!(s.contains("CODEX (30)") && s.contains("codex task"), "{s}");
    for v in [View::Dual, View::Projects, View::Active, View::Workspaces, View::Dashboard] {
        app.set_view(v);
        let _ = render(&mut app, 100, 30);
    }
}

#[test]
fn a_tool_installed_after_startup_is_found_by_refresh_agents_without_restarting() {
    let (t, mut app, rx) = setup_rx(|_| {});
    let bin = t.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    app.discovery_env = Some(env_for(&bin));
    app.set_view(View::Agents);
    pump(&mut app, &rx, |a| !a.discovering && !a.agents.is_empty());
    let state = |app: &agentterm::tui::app::App| app.agents.iter().find(|r| r.id.as_str() == "ollama").map(|r| r.install.clone());
    assert_eq!(state(&app), Some(Install::NotFound));
    // The installer adds the tool (and the PATH entry already points here); nothing restarts.
    standin(&bin, "ollama", "echo ollama version is 0.9.0");
    let _ = render(&mut app, 140, 35);
    click_action(&mut app, Action::AgentsRefresh);
    pump(&mut app, &rx, |a| !a.discovering);
    assert_eq!(state(&app), Some(Install::Detected));
    // Installation is not operational capability: detected, but no history adapter and no authentication claim.
    let r = app.agents.iter().find(|r| r.id.as_str() == "ollama").unwrap();
    assert!(!r.functional);
}
