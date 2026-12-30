//! Non-blocking workspace launch: the TUI hands the launch to a worker, stays responsive, refuses a second request,
//! shows per-entry progress, cancels between steps and shuts down cleanly. A gated fake terminal starter stands in for
//! Windows Terminal (unit/integration level: no terminal and no agent is started).
mod common;
use agentterm::launch::{AgentCall, HostWindow, Spawner, WaitOutcome};
use agentterm::tui::app::{App, Msg, View};
use common::*;
use ratatui::crossterm::event::KeyCode;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    cv: Condvar,
}

impl Gate {
    fn release(&self) {
        *self.open.lock().unwrap() = true;
        self.cv.notify_all();
    }
}

/// A terminal starter whose "wrapper registered" signal only arrives when the test opens the gate.
struct Gated {
    gate: Arc<Gate>,
    spawned: Arc<AtomicUsize>,
    panic_on_spawn: bool,
}

impl Spawner for Gated {
    fn windows_terminal(&self) -> Option<PathBuf> {
        Some(PathBuf::from("wt.exe"))
    }
    fn host_window(&self) -> HostWindow {
        HostWindow::Current
    }
    fn spawn_wt(&self, _wt: &Path, _args: &[OsString]) -> std::io::Result<()> {
        assert!(!self.panic_on_spawn, "simulated worker crash");
        self.spawned.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn spawn_console(&self, _me: &Path, _call: &AgentCall) -> std::io::Result<()> {
        Err(std::io::Error::other("no console"))
    }
    fn wait_started(&self, _call: &AgentCall, cancelled: &dyn Fn() -> bool) -> WaitOutcome {
        let mut open = self.gate.open.lock().unwrap();
        loop {
            if *open {
                return WaitOutcome::Registered;
            }
            if cancelled() {
                return WaitOutcome::Cancelled;
            }
            open = self.gate.cv.wait_timeout(open, Duration::from_millis(10)).unwrap().0;
        }
    }
}

fn gated(app: &mut App, panic_on_spawn: bool) -> (Arc<Gate>, Arc<AtomicUsize>) {
    let gate = Arc::new(Gate::default());
    let spawned = Arc::new(AtomicUsize::new(0));
    app.spawn_override =
        Some((PathBuf::from("agentterm.exe"), Arc::new(Gated { gate: gate.clone(), spawned: spawned.clone(), panic_on_spawn })));
    (gate, spawned)
}

fn stage_codex(app: &mut App, n: usize) {
    app.on_key(key(KeyCode::Char('1')));
    for i in 0..n {
        app.on_key(key(KeyCode::Char('+')));
        if i + 1 < n {
            app.on_key(key(KeyCode::Down));
        }
    }
    let _ = render(app, 120, 35);
}

fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for {what}");
}

fn pump_until(app: &mut App, rx: &std::sync::mpsc::Receiver<Msg>, mut done: impl FnMut(&App) -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        while let Ok(m) = rx.try_recv() {
            app.on_msg(m);
        }
        app.tick();
        if done(app) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out; status: {}", app.status);
}

#[test]
fn the_launch_runs_on_a_worker_so_input_and_rendering_stay_responsive_and_a_second_request_is_refused() {
    let (_t, mut app, rx) = setup_rx(|c| c.terminal.host_splits = true);
    let (gate, spawned) = gated(&mut app, false);
    stage_codex(&mut app, 3);
    let t0 = Instant::now();
    app.on_key(key(KeyCode::Char('L')));
    assert!(t0.elapsed() < Duration::from_millis(500), "L returned at once, not after the launch: {:?}", t0.elapsed());
    assert!(app.launch.is_some(), "a launch is in progress");
    wait_for("the first terminal command", || spawned.load(Ordering::SeqCst) >= 1);
    // Navigation, rendering and the strip all work while the worker waits for the first pane.
    let t1 = Instant::now();
    app.on_key(key(KeyCode::Down));
    let screen = render(&mut app, 120, 35);
    assert!(t1.elapsed() < Duration::from_millis(500), "input and drawing are not blocked: {:?}", t1.elapsed());
    assert!(screen.contains("Launching"), "progress is visible\n{screen}");
    assert!(screen.contains("Cancel"), "cancellation is offered\n{screen}");
    // A second launch (a double press) is refused with a reason and starts nothing.
    app.on_key(key(KeyCode::Char('L')));
    assert!(app.status_is_error && app.status.contains("already in progress"), "{}", app.status);
    assert_eq!(spawned.load(Ordering::SeqCst), 1, "no second launch started");
    // The pane registers: the next terminal command is issued and per-entry progress advances.
    gate.release();
    pump_until(&mut app, &rx, |a| a.launch.is_none());
    assert_eq!(spawned.load(Ordering::SeqCst), 3, "three panes = three ordered terminal commands");
    assert!(app.status.contains("launched: 3 session"), "{}", app.status);
    assert!(app.staged.is_empty(), "a clean launch clears the selection");
    // A new launch is accepted again.
    stage_codex(&mut app, 2);
    app.on_key(key(KeyCode::Char('L')));
    assert!(matches!(app.dialog, Some(agentterm::tui::app::Dialog::ActiveWarn { .. })), "the same sessions are still recorded as Starting");
    app.on_key(key(KeyCode::Enter));
    assert!(app.launch.is_some() && app.dialog.is_none(), "confirming the warning starts the launch");
    pump_until(&mut app, &rx, |a| a.launch.is_none());
}

#[test]
fn per_entry_progress_distinguishes_started_from_registered_and_never_claims_ready() {
    let (_t, mut app, rx) = setup_rx(|c| c.terminal.host_splits = true);
    let (gate, spawned) = gated(&mut app, false);
    stage_codex(&mut app, 2);
    app.on_key(key(KeyCode::Char('L')));
    wait_for("spawn", || spawned.load(Ordering::SeqCst) >= 1);
    pump_until(&mut app, &rx, |a| a.launch.as_ref().is_some_and(|l| l.started() == 2));
    let l = app.launch.as_ref().unwrap();
    assert_eq!((l.started(), l.registered()), (2, 0), "both started, neither registered yet");
    let screen = render(&mut app, 120, 35);
    assert!(!screen.to_lowercase().contains("ready"), "no entry is shown as ready\n{screen}");
    gate.release();
    pump_until(&mut app, &rx, |a| a.launch.is_none());
}

#[test]
fn escape_cancels_between_steps_keeps_started_panes_and_keeps_the_selection_for_a_retry() {
    let (_t, mut app, rx) = setup_rx(|c| c.terminal.host_splits = true);
    let (_gate, spawned) = gated(&mut app, false);
    stage_codex(&mut app, 3);
    app.on_key(key(KeyCode::Char('L')));
    wait_for("the first terminal command", || spawned.load(Ordering::SeqCst) >= 1);
    app.on_key(key(KeyCode::Esc));
    pump_until(&mut app, &rx, |a| a.launch.is_none());
    assert_eq!(spawned.load(Ordering::SeqCst), 1, "no terminal command after the cancel");
    assert!(app.status_is_error && app.status.to_lowercase().contains("cancel") && app.status.contains("keep running"), "{}", app.status);
    assert_eq!(app.staged.len(), 3, "the selection is kept so the rest can be launched again");
}

#[test]
fn quitting_during_a_launch_stops_and_joins_the_worker() {
    let (_t, mut app, _rx) = setup_rx(|c| c.terminal.host_splits = true);
    let (_gate, spawned) = gated(&mut app, false);
    stage_codex(&mut app, 3);
    app.on_key(key(KeyCode::Char('L')));
    wait_for("the first terminal command", || spawned.load(Ordering::SeqCst) >= 1);
    let l = app.launch.take().expect("running");
    let t0 = Instant::now();
    l.job.shutdown();
    assert!(t0.elapsed() < Duration::from_secs(2), "shutdown is prompt: {:?}", t0.elapsed());
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
}

#[test]
fn a_crashed_worker_never_leaves_the_ui_refusing_launches_forever() {
    let (_t, mut app, rx) = setup_rx(|c| c.terminal.host_splits = true);
    let _ = gated(&mut app, true);
    stage_codex(&mut app, 2);
    app.on_key(key(KeyCode::Char('L')));
    pump_until(&mut app, &rx, |a| a.launch.is_none());
    assert!(app.status_is_error && app.status.contains("stopped unexpectedly"), "{}", app.status);
    let _ = View::Dual;
}

#[test]
fn stale_events_from_an_older_launch_are_ignored() {
    let (_t, mut app, _rx) = setup_rx(|c| c.terminal.host_splits = true);
    app.on_msg(Msg::Launch(99, agentterm::launcher::JobEvent::Finished(Err("old".into()))));
    assert!(app.launch.is_none() && !app.status.contains("old"));
}

#[test]
fn three_or_more_split_panes_in_the_host_window_are_refused_by_default_with_safe_alternatives() {
    let (_t, mut app, _rx) = setup_rx(|_| {});
    let (_gate, spawned) = gated(&mut app, false);
    stage_codex(&mut app, 3);
    app.on_key(key(KeyCode::Char('L')));
    assert!(app.launch.is_none() && app.status_is_error, "{}", app.status);
    assert!(
        app.status.contains("wrong tab or pane") && app.status.contains("new window") && app.status.contains("host_splits"),
        "{}",
        app.status
    );
    assert_eq!(spawned.load(Ordering::SeqCst), 0, "nothing was started");
    assert_eq!(app.staged.len(), 3, "the selection is untouched");
    // The unsafe arrangements are not offered; Window (a dedicated window) and Tabs are.
    use agentterm::tui::app::PairMode;
    assert!(!app.mode_available(PairMode::Side, 3) && !app.mode_available(PairMode::Stacked, 3));
    assert!(app.mode_available(PairMode::Tabs, 3) && app.mode_available(PairMode::Window, 3));
    assert!(app.mode_available(PairMode::Side, 2), "two panes are a single command line and stay available");
    app.on_key(key(KeyCode::Char('V')));
    assert_eq!(app.pair_mode, PairMode::Tabs);
    app.on_key(key(KeyCode::Char('V')));
    assert_eq!(app.pair_mode, PairMode::Window, "V cycles through the safe arrangements");
}
