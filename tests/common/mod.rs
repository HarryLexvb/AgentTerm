//! Shared fixtures for the TUI integration tests.
#![allow(dead_code)]
use agentterm::agents::AgentAdapter;
use agentterm::agents::claude::ClaudeAdapter;
use agentterm::agents::codex::CodexAdapter;
use agentterm::config::Config;
use agentterm::platform::AppPaths;
use agentterm::storage::Store;
use agentterm::tui::app::{App, View};
use agentterm::tui::ui;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::fs;

pub fn key(c: KeyCode) -> KeyEvent {
    KeyEvent::new(c, KeyModifiers::NONE)
}

pub fn setup() -> (tempfile::TempDir, App) {
    setup_cfg(|_| {})
}

pub fn setup_cfg(tweak: impl FnOnce(&mut Config)) -> (tempfile::TempDir, App) {
    let (t, app, _rx) = setup_rx(tweak);
    (t, app)
}

/// Like `setup_cfg` but also returns the background-message receiver so tests can pump `Msg`s into the app.
pub fn setup_rx(tweak: impl FnOnce(&mut Config)) -> (tempfile::TempDir, App, std::sync::mpsc::Receiver<agentterm::tui::app::Msg>) {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    let (ch, cl) = (r.join("codex"), r.join("claude"));
    fs::create_dir_all(ch.join("sessions/2026/12")).unwrap();
    fs::create_dir_all(cl.join("projects/p")).unwrap();
    let proj = r.join("proj");
    fs::create_dir_all(&proj).unwrap();
    let cwd = proj.to_string_lossy().replace('\\', "\\\\");
    for i in 0..30 {
        fs::write(
            ch.join(format!("sessions/2026/12/rollout-x-00000000-0000-4000-8000-{i:012}.jsonl")),
            format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"00000000-0000-4000-8000-{i:012}\",\"cwd\":\"{cwd}\",\"timestamp\":\"2026-12-01T10:00:00Z\"}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"codex task {i} 日本語\"}}]}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":\"done {i}\\u001b[31m\"}}]}}}}\n"),
        )
        .unwrap();
    }
    fs::write(
        cl.join("projects/p/aaaaaaaa-0000-4000-8000-000000000001.jsonl"),
        format!("{{\"type\":\"user\",\"cwd\":\"{cwd}\",\"message\":{{\"role\":\"user\",\"content\":\"claude question\"}}}}\n{{\"type\":\"assistant\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"claude answer\"}}]}}}}\n"),
    )
    .unwrap();
    let mut cfg = Config::default();
    // These fixtures never require or invoke an installed agent. Launch tests use
    // fake Spawners; any executable probe is confined to these harmless stubs.
    let codex_exe = r.join("fixture-codex.cmd");
    let claude_exe = r.join("fixture-claude.cmd");
    fs::write(&codex_exe, "@echo off\r\necho codex-cli 0.0.0-test\r\n").unwrap();
    fs::write(&claude_exe, "@echo off\r\necho Claude Code 0.0.0-test\r\n").unwrap();
    cfg.agents.codex.executable = Some(codex_exe);
    cfg.agents.claude.executable = Some(claude_exe);
    cfg.agents.codex.home = Some(ch);
    cfg.agents.claude.home = Some(cl);
    tweak(&mut cfg);
    let mut adapters: Vec<Box<dyn AgentAdapter>> =
        vec![Box::new(CodexAdapter::new(&cfg)), Box::new(ClaudeAdapter::new(&cfg).with_swap_profiles(vec![]))];
    if cfg.integrations_dir.is_some() {
        adapters.extend(agentterm::agents::build_adapters(&cfg).into_iter().filter(|a| a.custom_descriptor().is_some()));
    }
    let mut store = Store::open_at(&r.join("d/index.db"), &r.join("d/user.db")).unwrap();
    agentterm::indexer::refresh(&mut store, &adapters, &cfg).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let paths = AppPaths { config_file: r.join("c.toml"), data_dir: r.join("d") };
    let mut app = App::new(store, paths, cfg, adapters, tx, View::Dual);
    app.reload();
    (tmp, app, rx)
}

/// Delivers pending background messages (directory listings, refresh results) until `done` or a timeout.
pub fn pump(app: &mut App, rx: &std::sync::mpsc::Receiver<agentterm::tui::app::Msg>, mut done: impl FnMut(&App) -> bool) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < end {
        while let Ok(m) = rx.try_recv() {
            app.on_msg(m);
        }
        if done(app) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("timed out pumping background messages");
}

pub fn render(app: &mut App, w: u16, h: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| ui::draw(f, app)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..h).map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>()).collect::<Vec<_>>().join("\n")
}

pub fn render_buffer(app: &mut App, w: u16, h: u16) -> ratatui::buffer::Buffer {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| ui::draw(f, app)).unwrap();
    t.backend().buffer().clone()
}

/// Text of one buffer row.
pub fn row_text(buf: &ratatui::buffer::Buffer, y: u16) -> String {
    (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect()
}
