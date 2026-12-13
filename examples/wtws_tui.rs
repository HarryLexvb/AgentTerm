//! Opt-in probe that drives the real TUI (key events into `App`) over a synthetic history, with the real launch
//! pipeline and a real Windows Terminal, but a harmless stand-in instead of AgentTerm's wrapper (so no agent starts).
//! `cargo run --example wtws_tui -- <wrapper.cmd> <home> <root> <window|tab> <side|stacked|tabs|window> <2|3|4>`
//! Production path end to end: the TUI starts the launch on its worker, `SystemSpawner` issues the terminal commands and
//! waits on the registry, and every pane runs the real `agentterm __run` wrapper (via `<wrapper.cmd>`, which only sets
//! isolating environment variables) around the harmless `standin` agent configured in `<home>\config.toml`.
//! PROBE_PRESS_L_AGAIN=1 presses L a second time while the launch runs; PROBE_ESC_AFTER_REGISTERED=<n> presses Esc then.
//! `PROBE_HOST=<name>` makes the tab destination target that named host window. Driven by `tools/wtprobe_ws.ps1`.
//! Synthetic sessions: Codex in `<root>\pa`, `pb`, `pc` (newest first) and Claude in `<root>\pd`. Two or three panes
//! stage Codex sessions; four add the Claude session.
use agentterm::agents::AgentAdapter;
use agentterm::agents::claude::ClaudeAdapter;
use agentterm::agents::codex::CodexAdapter;
use agentterm::config::Config;
use agentterm::launch::{HostWindow, Spawner};
use agentterm::platform::AppPaths;
use agentterm::storage::Store;
use agentterm::tui::app::{Action, App, PairMode, View};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The production spawner, except the host window comes from `PROBE_HOST` (the probe is not itself inside a terminal).
struct Real(agentterm::launch::SystemSpawner);
impl Spawner for Real {
    fn windows_terminal(&self) -> Option<PathBuf> {
        self.0.windows_terminal()
    }
    fn host_window(&self) -> HostWindow {
        std::env::var("PROBE_HOST").map(HostWindow::Named).unwrap_or(HostWindow::NotInTerminal)
    }
    fn spawn_wt(&self, wt: &Path, args: &[OsString]) -> std::io::Result<()> {
        self.0.spawn_wt(wt, args)
    }
    fn spawn_console(&self, _me: &Path, _call: &agentterm::launch::AgentCall) -> std::io::Result<()> {
        Err(std::io::Error::other("console fallback not used by the probe"))
    }
    fn wait_started(&self, call: &agentterm::launch::AgentCall, cancelled: &dyn Fn() -> bool) -> agentterm::launch::WaitOutcome {
        self.0.wait_started(call, cancelled)
    }
    fn wrapper_alive(&self, call: &agentterm::launch::AgentCall) -> bool {
        self.0.wrapper_alive(call)
    }
}

fn key(c: KeyCode) -> KeyEvent {
    KeyEvent::new(c, KeyModifiers::NONE)
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (wrapper, home, root) = (PathBuf::from(&a[0]), PathBuf::from(&a[1]), PathBuf::from(&a[2]));
    let n: usize = a[5].parse().unwrap();
    let data = root.join("tui-data");
    let _ = std::fs::remove_dir_all(&data);
    let (ch, cl) = (data.join("codex"), data.join("claude"));
    std::fs::create_dir_all(ch.join("sessions/2026/12")).unwrap();
    std::fs::create_dir_all(cl.join("projects/p")).unwrap();
    for (i, d) in ["pa", "pb", "pc"].iter().enumerate() {
        let dir = root.join(d).to_string_lossy().replace('\\', "\\\\");
        // `pa` is the newest so the list order is pa, pb, pc.
        let ts = format!("2026-12-01T10:0{}:00Z", 3 - i);
        let id = format!("00000000-0000-4000-8000-00000000000{}", i + 1);
        std::fs::write(
            ch.join(format!("sessions/2026/12/rollout-x-{id}.jsonl")),
            format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":\"{dir}\",\"timestamp\":\"{ts}\"}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"probe task {d}\"}}]}}}}\n"),
        )
        .unwrap();
    }
    let dir = root.join("pd").to_string_lossy().replace('\\', "\\\\");
    std::fs::write(
        cl.join("projects/p/aaaaaaaa-0000-4000-8000-000000000001.jsonl"),
        format!("{{\"type\":\"user\",\"cwd\":\"{dir}\",\"timestamp\":\"2026-12-01T09:00:00Z\",\"message\":{{\"role\":\"user\",\"content\":\"probe claude\"}}}}\n"),
    )
    .unwrap();
    let mut cfg = Config::default();
    cfg.agents.codex.home = Some(ch);
    cfg.agents.claude.home = Some(cl);
    cfg.terminal.destination = a[3].clone();
    let adapters: Vec<Box<dyn AgentAdapter>> =
        vec![Box::new(CodexAdapter::new(&cfg)), Box::new(ClaudeAdapter::new(&cfg).with_swap_profiles(vec![]))];
    let mut store = Store::open_at(&data.join("d/index.db"), &data.join("d/user.db")).unwrap();
    agentterm::indexer::refresh(&mut store, &adapters, &cfg).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    // The registry the wrapper writes to (through AGENTTERM_HOME in `wrapper.cmd`) is the one the TUI waits on.
    let paths = AppPaths { config_file: home.join("config.toml"), data_dir: home.join("data") };
    let mut app = App::new(store, paths, cfg, adapters, tx, View::Dual);
    app.reload();
    app.spawn_override = Some((wrapper, std::sync::Arc::new(Real(agentterm::launch::SystemSpawner { paths: app.paths.clone() }))));
    // The same keys a user presses: Codex history, `+` on consecutive rows, then Claude history `+`.
    app.on_key(key(KeyCode::Char('1')));
    for i in 0..n.min(3) {
        app.on_key(key(KeyCode::Char('+')));
        if i + 1 < n.min(3) {
            app.on_key(key(KeyCode::Down));
        }
    }
    if n == 4 {
        app.on_key(key(KeyCode::Char('2')));
        app.on_key(key(KeyCode::Char('+')));
    }
    let mode = match a[4].as_str() {
        "stacked" => PairMode::Stacked,
        "tabs" => PairMode::Tabs,
        "window" => PairMode::Window,
        _ => PairMode::Side,
    };
    app.perform(Action::SetMode(mode)); // the strip's arrangement control
    let t0 = std::time::Instant::now();
    app.on_key(key(KeyCode::Char('L')));
    let returned = t0.elapsed();
    let mut again = String::new();
    if std::env::var("PROBE_PRESS_L_AGAIN").is_ok() {
        app.on_key(key(KeyCode::Char('L')));
        again = app.status.clone();
    }
    let esc_after: Option<usize> = std::env::var("PROBE_ESC_AFTER_REGISTERED").ok().and_then(|v| v.parse().ok());
    // Pump the worker's messages like the event loop does, until the launch ends.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(90);
    let mut worst_key = std::time::Duration::ZERO;
    while app.launch.is_some() && std::time::Instant::now() < end {
        if let Ok(m) = rx.recv_timeout(std::time::Duration::from_millis(50)) {
            app.on_msg(m);
        }
        let k0 = std::time::Instant::now();
        app.on_key(key(KeyCode::Down)); // input stays serviced while the worker waits
        worst_key = worst_key.max(k0.elapsed());
        if let (Some(n), Some(l)) = (esc_after, &app.launch)
            && l.registered() >= n
            && !l.job.is_cancelled()
        {
            app.on_key(key(KeyCode::Esc));
        }
        app.tick();
    }
    println!("l_returned_ms={} worst_key_ms={} second_l={:?}", returned.as_millis(), worst_key.as_millis(), again);
    println!(
        "status_error={} status={:?} staged_left={} dialog={}",
        app.status_is_error,
        app.status,
        app.staged.len(),
        match &app.dialog {
            None => "none".to_string(),
            Some(agentterm::tui::app::Dialog::ActiveWarn { lines, .. }) => format!("ActiveWarn {lines:?}"),
            Some(_) => "other".to_string(),
        }
    );
}
