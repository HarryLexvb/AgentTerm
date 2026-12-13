//! Runs one workspace launch off the UI thread.
//!
//! The pipeline in `launch` blocks while it waits for each pane (see `Spawner::wait_started`), so the TUI starts it
//! here and keeps rendering. A `Job` owns a worker thread, a cancellation flag and nothing else: progress and the final
//! report flow back as `JobEvent`s through a callback (the TUI forwards them over its existing message channel).
//! Cancellation is honored between terminal commands and while waiting; it never closes a started tab or pane.
use crate::error::Result;
use crate::launch::{self, AgentCall, EntryState, LaunchObserver, LaunchOptions, LaunchReport, Spawner};
use crate::platform::AppPaths;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

/// Everything a launch needs, as plain data. `me`/`spawner` are `None` in production (the running executable and the
/// real Windows Terminal starter); probes and tests substitute them.
pub struct LaunchRequest {
    pub calls: Vec<AgentCall>,
    pub workspace: Option<String>,
    pub opts: LaunchOptions,
    pub me: Option<PathBuf>,
    pub spawner: Option<Arc<dyn Spawner + Send + Sync>>,
}

#[derive(Debug)]
pub enum JobEvent {
    /// One entry changed state.
    Entry { index: usize, state: EntryState },
    /// The launch ended (always sent exactly once).
    Finished(std::result::Result<LaunchReport, String>),
}

struct Obs {
    cancel: Arc<AtomicBool>,
    notify: Box<dyn Fn(JobEvent) + Send>,
}

impl LaunchObserver for Obs {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    fn entry(&self, index: usize, state: &EntryState) {
        (self.notify)(JobEvent::Entry { index, state: state.clone() });
    }
}

/// A running launch. Dropping it cancels and joins, so no worker outlives its owner.
pub struct Job {
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Job {
    pub fn start(req: LaunchRequest, paths: AppPaths, notify: Box<dyn Fn(JobEvent) + Send>) -> Job {
        let cancel = Arc::new(AtomicBool::new(false));
        let obs = Obs { cancel: cancel.clone(), notify };
        let thread = std::thread::Builder::new().name("agentterm-launch".into()).spawn(move || {
            let result = run(&req, &paths, &obs).map_err(|e| e.to_string());
            (obs.notify)(JobEvent::Finished(result));
        });
        Job { cancel, thread: thread.ok() }
    }

    /// Asks the worker to stop before its next terminal command. Idempotent; started entries keep running.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// The worker thread has ended (normally right after sending `Finished`).
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }

    /// Cancels and waits for the worker (bounded: every wait inside the pipeline checks the flag within ~100 ms).
    pub fn shutdown(mut self) {
        self.cancel();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(req: &LaunchRequest, paths: &AppPaths, obs: &Obs) -> Result<LaunchReport> {
    let ws = req.workspace.as_deref();
    match (&req.me, &req.spawner) {
        (Some(me), Some(sp)) => launch::launch_with_spawner(&req.calls, paths, ws, &req.opts, me, sp.as_ref(), obs),
        _ => {
            let me = std::env::current_exe().map_err(crate::error::io_err("locating agentterm executable"))?;
            launch::launch_with_spawner(&req.calls, paths, ws, &req.opts, &me, &launch::SystemSpawner { paths: paths.clone() }, obs)
        }
    }
}
