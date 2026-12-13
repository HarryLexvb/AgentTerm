//! Runs history cleanup off the UI thread: planning (one metadata check per candidate file) and execution (removal or
//! quarantine, index reconciliation) for bulk scopes can touch thousands of files, so the TUI starts them here and keeps
//! rendering. The worker opens its own SQLite connection and its own adapters; every safety rule still lives in
//! `deletion` (this module only schedules it, reports progress and honors cancellation between conversations).
//! One job at a time: the TUI refuses a second request while `Job` exists, so cleanups never race each other.
use crate::agents::build_adapters;
use crate::config::Config;
use crate::deletion::{self, Control, Guards, Mode, Options, Outcome, Plan, Scope};
use crate::platform::AppPaths;
use crate::procscan::SystemLister;
use crate::registry::{Registry, SystemProbe, now_secs};
use crate::storage::Store;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub enum Request {
    /// Resolve and validate `scope` (nothing is modified).
    Plan { scope: Scope, mode: Mode, options: Options, agents_closed: bool },
    /// Remove what the previewed plan allows, re-validating each conversation first.
    Execute(Box<Plan>),
}

pub enum Event {
    Planned(std::result::Result<Box<Plan>, String>),
    Progress { done: usize, total: usize },
    Finished(Box<Outcome>),
    Failed(String),
}

struct Ctl {
    cancel: Arc<AtomicBool>,
    notify: Arc<dyn Fn(Event) + Send + Sync>,
    last: std::sync::Mutex<Instant>,
}

impl Control for Ctl {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    fn progress(&self, done: usize, total: usize) {
        // At most about ten updates per second, however many files are processed.
        if let Ok(mut t) = self.last.lock()
            && (t.elapsed() >= Duration::from_millis(100) || done + 1 >= total)
        {
            *t = Instant::now();
            (self.notify)(Event::Progress { done, total });
        }
    }
}

/// A running cleanup step. Dropping it cancels and joins the worker.
pub struct Job {
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub executing: bool,
}

impl Job {
    pub fn start(req: Request, paths: AppPaths, cfg: Config, notify: Arc<dyn Fn(Event) + Send + Sync>) -> Job {
        let cancel = Arc::new(AtomicBool::new(false));
        let executing = matches!(req, Request::Execute(_));
        let ctl = Ctl { cancel: cancel.clone(), notify: notify.clone(), last: std::sync::Mutex::new(Instant::now()) };
        let thread = std::thread::Builder::new()
            .name("agentterm-cleanup".into())
            .spawn(move || {
                let ev = match run(req, &paths, &cfg, &ctl) {
                    Ok(e) => e,
                    Err(e) => Event::Failed(e),
                };
                (ctl.notify)(ev);
            })
            .ok();
        Job { cancel, thread, executing }
    }

    /// Stops before the next conversation (or before planning finishes). Completed removals stay removed.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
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

fn run(req: Request, paths: &AppPaths, cfg: &Config, ctl: &Ctl) -> std::result::Result<Event, String> {
    let mut store = Store::open(paths).map_err(|e| e.to_string())?;
    let adapters = build_adapters(cfg);
    let reg = Registry::open(paths).ok();
    let lister = SystemLister;
    let probe = SystemProbe;
    match req {
        Request::Plan { scope, mode, options, agents_closed } => {
            let guards = Guards { registry: reg.as_ref(), probe: &probe, lister: &lister, agents_closed };
            deletion::build_plan_with(&store, &adapters, &guards, scope, mode, options, now_secs())
                .map(|p| Event::Planned(Ok(Box::new(p))))
                .map_err(|e| e.to_string())
        }
        Request::Execute(plan) => {
            let guards = Guards { registry: reg.as_ref(), probe: &probe, lister: &lister, agents_closed: plan.agents_closed };
            let out = deletion::execute_with(&plan, &mut store, &adapters, &guards, paths, now_secs(), ctl);
            Ok(Event::Finished(Box::new(out)))
        }
    }
}
