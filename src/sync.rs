//! Live history synchronization: a notify watcher feeds a bounded queue; one worker thread debounces the
//! events and indexes only the changed paths. Agent files are only ever read.
use crate::agents::{AgentAdapter, build_adapters};
use crate::config::Config;
use crate::indexer;
use crate::platform::AppPaths;
use crate::storage::Store;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Capacity of the watcher → worker queue; overflow triggers one full refresh instead of unbounded growth.
pub const QUEUE_CAPACITY: usize = 1024;
/// More distinct pending paths than this collapse into one full refresh.
pub const MAX_PENDING: usize = 5000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncState {
    /// Watching; nothing to do.
    Live,
    Updating,
    Updated {
        indexed: usize,
        removed: usize,
    },
    Paused,
    /// No watcher could be started (reason attached); manual refresh still works.
    Unavailable(String),
    /// The last update failed (reason attached); the next event or a manual refresh retries.
    Failed(String),
    /// Disabled by configuration.
    Off,
}

impl SyncState {
    pub fn label(&self) -> &'static str {
        match self {
            SyncState::Live => "Live",
            SyncState::Updating => "Updating",
            SyncState::Updated { .. } => "Updated",
            SyncState::Paused => "Paused",
            SyncState::Unavailable(_) => "Watcher unavailable",
            SyncState::Failed(_) => "Refresh failed",
            SyncState::Off => "Sync off",
        }
    }
}

enum Input {
    Paths(Vec<PathBuf>),
    /// Events were lost (queue full or watcher error): a full refresh is required.
    Rescan,
    Pause(bool),
    Stop,
}

pub struct SyncHandle {
    tx: SyncSender<Input>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    full_refreshes: Arc<std::sync::atomic::AtomicU64>,
    live_roots: Arc<AtomicUsize>,
}

impl SyncHandle {
    /// Number of history roots currently registered with the OS watcher.
    pub fn watched_roots(&self) -> usize {
        self.live_roots.load(Ordering::SeqCst)
    }

    /// How many full index refreshes this worker has run (incremental path batches do not count).
    pub fn full_refreshes(&self) -> u64 {
        self.full_refreshes.load(Ordering::SeqCst)
    }

    /// Requests a full refresh through the worker (used after lost events or a manual refresh).
    pub fn rescan(&self) {
        let _ = self.tx.send(Input::Rescan);
    }

    pub fn set_paused(&self, paused: bool) {
        let _ = self.tx.send(Input::Pause(paused));
    }

    /// Stops the worker and waits for it (it exits at its next wakeup, within one debounce interval).
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.tx.try_send(Input::Stop);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for SyncHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Every configured history root, existing or not.
fn configured_roots(adapters: &[Box<dyn AgentAdapter>]) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = adapters
        .iter()
        .filter(|a| a.capabilities().contains(&crate::agents::Capability::LiveMonitor))
        .flat_map(|a| a.storage_roots())
        .map(|r| r.path)
        .collect();
    v.sort();
    v.dedup();
    v
}

/// The nearest ancestor of `p` (excluding `p`) that exists as a directory.
fn nearest_existing_parent(p: &Path) -> Option<PathBuf> {
    p.ancestors().skip(1).find(|a| a.is_dir()).map(Path::to_path_buf)
}

/// True when an event path can concern a history root: inside it, the root itself, or one of its ancestors
/// (the parent watch reports the root being created, renamed or removed).
fn concerns_roots(event_path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|r| event_path.starts_with(r) || r.starts_with(event_path))
}

/// Owns the OS watcher and keeps it registered on the roots that currently exist.
///
/// Each root is watched recursively while it exists. Its nearest existing ancestor is watched non-recursively, so the
/// root being deleted, renamed away or (re)created is reported without watching any unrelated tree. `reconcile` is
/// idempotent: it never registers the same path twice and re-registers a root that came back.
struct RootWatcher {
    watcher: RecommendedWatcher,
    roots: Vec<PathBuf>,
    watched_roots: HashSet<PathBuf>,
    watched_parents: HashSet<PathBuf>,
    live_roots: Arc<AtomicUsize>,
}

struct Reconciled {
    /// A root appeared or disappeared (a full refresh is warranted).
    changed: bool,
    /// Roots currently watched.
    live: usize,
    /// Roots that exist but could not be watched.
    errors: Vec<String>,
}

impl RootWatcher {
    fn reconcile(&mut self) -> Reconciled {
        let mut changed = false;
        let mut errors = Vec::new();
        for root in &self.roots {
            let exists = root.is_dir();
            let watched = self.watched_roots.contains(root);
            if exists && !watched {
                match self.watcher.watch(root, RecursiveMode::Recursive) {
                    Ok(()) => {
                        self.watched_roots.insert(root.clone());
                        changed = true;
                    }
                    Err(e) => errors.push(format!("{}: {e}", root.display())),
                }
            } else if !exists && watched {
                let _ = self.watcher.unwatch(root);
                self.watched_roots.remove(root);
                changed = true;
            }
        }
        let desired: HashSet<PathBuf> = self.roots.iter().filter_map(|r| nearest_existing_parent(r)).collect();
        for stale in self.watched_parents.difference(&desired).cloned().collect::<Vec<_>>() {
            let _ = self.watcher.unwatch(&stale);
            self.watched_parents.remove(&stale);
        }
        for p in desired {
            if !self.watched_parents.contains(&p) && self.watcher.watch(&p, RecursiveMode::NonRecursive).is_ok() {
                self.watched_parents.insert(p);
            }
        }
        let live = self.watched_roots.len();
        self.live_roots.store(live, Ordering::SeqCst);
        Reconciled { changed, live, errors }
    }

    fn all_present(&self) -> bool {
        self.roots.iter().all(|r| self.watched_roots.contains(r))
    }
}

const RECONCILE_MIN: Duration = Duration::from_secs(1);
const RECONCILE_MAX: Duration = Duration::from_secs(30);

/// Starts live sync. `report` is called from the worker thread on every state change.
pub fn start(paths: AppPaths, cfg: Config, report: impl Fn(SyncState) + Send + 'static) -> SyncHandle {
    let (tx, rx) = mpsc::sync_channel::<Input>(QUEUE_CAPACITY);
    let overflow = Arc::new(AtomicBool::new(false));
    let adapters = build_adapters(&cfg);
    let roots = configured_roots(&adapters);
    let debounce = Duration::from_millis(cfg.sync.debounce_ms.clamp(50, 10_000));
    let live_roots = Arc::new(AtomicUsize::new(0));

    let mut root_watcher: Option<RootWatcher> = None;
    let mut initial = SyncState::Live;
    let (etx, eflag, filter_roots) = (tx.clone(), overflow.clone(), roots.clone());
    let created = notify::recommended_watcher(move |res: notify::Result<notify::Event>| match res {
        Ok(ev) => {
            if matches!(ev.kind, EventKind::Access(_)) {
                return;
            }
            // Parent watches also see unrelated siblings; only events that can concern a root enter the queue.
            let paths: Vec<PathBuf> = ev.paths.into_iter().filter(|p| concerns_roots(p, &filter_roots)).collect();
            if paths.is_empty() {
                return;
            }
            if etx.try_send(Input::Paths(paths)).is_err() {
                eflag.store(true, Ordering::SeqCst);
            }
        }
        Err(_) => eflag.store(true, Ordering::SeqCst),
    });
    match created {
        Ok(w) => {
            let mut rw = RootWatcher {
                watcher: w,
                roots: roots.clone(),
                watched_roots: HashSet::new(),
                watched_parents: HashSet::new(),
                live_roots: live_roots.clone(),
            };
            let r = rw.reconcile();
            if r.live == 0 {
                initial = SyncState::Unavailable(if r.errors.is_empty() {
                    "no agent history directory exists".into()
                } else {
                    r.errors.join("; ")
                });
            }
            root_watcher = Some(rw);
        }
        Err(e) => initial = SyncState::Unavailable(e.to_string()),
    }

    let report = Arc::new(Mutex::new(report));
    let stop = Arc::new(AtomicBool::new(false));
    let (flag, worker_report, worker_stop) = (overflow.clone(), report.clone(), stop.clone());
    let full_refreshes = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let worker_full = full_refreshes.clone();
    let unavailable = root_watcher.is_none();
    let emit = move |s: SyncState| {
        if let Ok(f) = worker_report.lock() {
            f(s)
        }
    };
    let join = std::thread::Builder::new()
        .name("agentterm-sync".into())
        .spawn(move || {
            emit(initial);
            if unavailable {
                return;
            }
            worker(paths, cfg, adapters, rx, flag, worker_stop, debounce, &worker_full, root_watcher, &emit);
        })
        .ok();
    SyncHandle { tx, stop, join, full_refreshes, live_roots }
}

fn reconcile_roots(
    roots: &mut Option<RootWatcher>,
    rescan: &mut bool,
    unavailable: &mut bool,
    next: &mut Option<Instant>,
    backoff: &mut Duration,
    emit: &dyn Fn(SyncState),
) {
    let Some(rw) = roots.as_mut() else { return };
    let r = rw.reconcile();
    if r.changed {
        *rescan = true;
    }
    if r.live == 0 {
        if !*unavailable {
            *unavailable = true;
            emit(SyncState::Unavailable(if r.errors.is_empty() {
                "no agent history directory exists".into()
            } else {
                r.errors.join("; ")
            }));
        }
    } else if *unavailable {
        *unavailable = false;
        emit(SyncState::Live);
    }
    if rw.all_present() {
        *next = None;
        *backoff = RECONCILE_MIN;
    } else {
        *next = Some(Instant::now() + *backoff);
        *backoff = (*backoff * 2).min(RECONCILE_MAX);
    }
}

#[allow(clippy::too_many_arguments)]
fn worker(
    paths: AppPaths,
    cfg: Config,
    adapters: Vec<Box<dyn AgentAdapter>>,
    rx: mpsc::Receiver<Input>,
    overflow: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    debounce: Duration,
    full_refreshes: &std::sync::atomic::AtomicU64,
    mut roots: Option<RootWatcher>,
    emit: &dyn Fn(SyncState),
) {
    let mut store: Option<Store> = None;
    let mut unavailable = roots.as_ref().is_some_and(|r| r.watched_roots.is_empty());
    let mut next_reconcile: Option<Instant> = None;
    let mut backoff = RECONCILE_MIN;
    if roots.as_ref().is_some_and(|r| !r.all_present()) {
        next_reconcile = Some(Instant::now() + backoff);
    }
    let mut pending: HashSet<PathBuf> = HashSet::new();
    let mut rescan = false;
    let mut paused = false;
    let mut first_pending: Option<Instant> = None;
    let max_wait = debounce * 5;
    while !stop.load(Ordering::SeqCst) {
        let wait = if pending.is_empty() && !rescan { Duration::from_millis(500) } else { debounce };
        match rx.recv_timeout(wait) {
            Ok(Input::Paths(p)) => {
                // A root may have been created, renamed or removed: re-register before anything else.
                reconcile_roots(&mut roots, &mut rescan, &mut unavailable, &mut next_reconcile, &mut backoff, emit);
                if !paused {
                    first_pending.get_or_insert_with(Instant::now);
                    pending.extend(p);
                    if pending.len() > MAX_PENDING {
                        pending.clear();
                        rescan = true;
                    }
                } else {
                    rescan = true;
                }
                // Keep absorbing a burst; only act once it has been quiet for `debounce` (or max_wait elapsed).
                if first_pending.is_some_and(|t| t.elapsed() < max_wait) {
                    continue;
                }
            }
            Ok(Input::Rescan) => {
                reconcile_roots(&mut roots, &mut rescan, &mut unavailable, &mut next_reconcile, &mut backoff, emit);
                rescan = true;
            }
            Ok(Input::Pause(p)) => {
                paused = p;
                if p {
                    pending.clear();
                    first_pending = None;
                    emit(SyncState::Paused);
                } else {
                    rescan = true; // anything may have changed while paused
                    emit(SyncState::Live);
                }
                continue;
            }
            Ok(Input::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if next_reconcile.is_some_and(|t| Instant::now() >= t) {
            // Safety net for lost notifications and absent drives: bounded exponential backoff, never a busy loop.
            reconcile_roots(&mut roots, &mut rescan, &mut unavailable, &mut next_reconcile, &mut backoff, emit);
        }
        if overflow.swap(false, Ordering::SeqCst) && !paused {
            rescan = true;
            reconcile_roots(&mut roots, &mut rescan, &mut unavailable, &mut next_reconcile, &mut backoff, emit);
        }
        if paused || (pending.is_empty() && !rescan) {
            continue;
        }
        emit(SyncState::Updating);
        first_pending = None;
        let result = (|| -> Result<indexer::RefreshStats, String> {
            if store.is_none() {
                store = Some(Store::open(&paths).map_err(|e| e.to_string())?);
            }
            let s = store.as_mut().expect("opened above");
            if rescan {
                full_refreshes.fetch_add(1, Ordering::SeqCst);
                indexer::refresh(s, &adapters, &cfg).map_err(|e| e.to_string())
            } else {
                let batch: Vec<PathBuf> = pending.iter().cloned().collect();
                indexer::refresh_paths(s, &adapters, &cfg, &batch).map_err(|e| e.to_string())
            }
        })();
        match result {
            Ok(stats) => {
                // A file that was mid-write (or locked by the agent) gets exactly one more attempt.
                let retry = std::mem::take(&mut pending).into_iter().filter(|p| stats.retry.contains(p)).collect::<Vec<_>>();
                let was_rescan = std::mem::take(&mut rescan);
                if !was_rescan && !retry.is_empty() {
                    pending.extend(retry);
                }
                emit(if stats.errors.is_empty() || !pending.is_empty() {
                    SyncState::Updated { indexed: stats.indexed, removed: stats.removed }
                } else {
                    SyncState::Failed(format!("{} file(s) could not be read", stats.errors.len()))
                });
                if pending.is_empty() {
                    emit(SyncState::Live);
                }
            }
            Err(e) => {
                store = None; // reopen next time
                rescan = true;
                emit(SyncState::Failed(e));
                std::thread::sleep(Duration::from_millis(1000).min(debounce * 4));
            }
        }
    }
}
