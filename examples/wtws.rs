//! Windows Terminal probe driver that runs AgentTerm's production launch path: `launch_with_spawner` with the real
//! `SystemSpawner` (terminal commands and the registry handshake), the real `agentterm __run` wrapper in every pane
//! (reached through a small `.cmd` that only sets isolating environment variables) and a harmless stand-in as the agent.
//! `cargo run --example wtws -- <home> <wrapper.cmd> <window|tab> <panes|tabs> <side|stacked> <agent>|<dir>[|<session>]...`
//! Env: PROBE_HOST=<name> targets that host window for the tab destination; PROBE_CANCEL_AFTER_REGISTERED=<n> cancels
//! after n entries registered; PROBE_INTERFERE="<n>:<wt args>" runs `wt <args>` (what a user could do) right after
//! entry n registered, before the next step; PROBE_PAUSE_MS=<ms> pauses after each registration (slow-wrapper emulation).
use agentterm::domain::AgentId;
use agentterm::launch::*;
use agentterm::platform::AppPaths;
use agentterm::workspaces::Layout;
use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// The production spawner, except the host window comes from `PROBE_HOST` (the probe is not itself inside a terminal).
struct Host {
    inner: SystemSpawner,
}
impl Spawner for Host {
    fn windows_terminal(&self) -> Option<PathBuf> {
        self.inner.windows_terminal()
    }
    fn host_window(&self) -> HostWindow {
        std::env::var("PROBE_HOST").map(HostWindow::Named).unwrap_or(HostWindow::NotInTerminal)
    }
    fn spawn_wt(&self, wt: &Path, args: &[OsString]) -> std::io::Result<()> {
        self.inner.spawn_wt(wt, args)
    }
    fn spawn_console(&self, _me: &Path, _call: &AgentCall) -> std::io::Result<()> {
        Err(std::io::Error::other("console fallback not used by the probe"))
    }
    fn wait_started(&self, call: &AgentCall, cancelled: &dyn Fn() -> bool) -> WaitOutcome {
        self.inner.wait_started(call, cancelled)
    }
    fn wrapper_alive(&self, call: &AgentCall) -> bool {
        self.inner.wrapper_alive(call)
    }
}

struct Watch {
    t0: Instant,
    registered: Cell<usize>,
    cancel_after: Option<usize>,
    interfere: Option<(usize, Vec<String>)>,
    pause_ms: u64,
    log: RefCell<Vec<String>>,
}
impl LaunchObserver for Watch {
    fn cancelled(&self) -> bool {
        self.cancel_after.is_some_and(|n| self.registered.get() >= n)
    }
    fn entry(&self, i: usize, s: &EntryState) {
        self.log.borrow_mut().push(format!("{:>6}ms entry {i}: {s:?}", self.t0.elapsed().as_millis()));
        if *s == EntryState::Registered {
            self.registered.set(self.registered.get() + 1);
            if let Some((n, args)) = &self.interfere
                && *n == i
                && let Some(wt) = wt_path()
            {
                let _ = std::process::Command::new(wt).args(args).status();
            }
            if self.pause_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(self.pause_ms));
            }
        }
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a[0] == "regdump" {
        // `wtws regdump <home>`: the launch registry as the wrapper left it (one line per launch, oldest first).
        let paths = AppPaths { config_file: PathBuf::from(&a[1]).join("config.toml"), data_dir: PathBuf::from(&a[1]).join("data") };
        let reg = agentterm::registry::Registry::open(&paths).expect("registry");
        let mut rows = reg.list().expect("list");
        rows.reverse();
        for l in rows {
            println!(
                "reg agent={} dir={} session={} state={:?} wrapper_pid={} agent_pid={} exit={:?}",
                l.agent.as_str(),
                std::path::Path::new(&l.dir).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                l.native_id.unwrap_or_default(),
                l.state,
                l.wrapper_pid.is_some(),
                l.agent_pid.is_some(),
                l.exit_code
            );
        }
        return;
    }
    let home = PathBuf::from(&a[0]);
    let paths = AppPaths { config_file: home.join("config.toml"), data_dir: home.join("data") };
    let calls: Vec<AgentCall> = a[5..]
        .iter()
        .map(|spec| {
            let mut p = spec.split('|');
            let agent = AgentId::new(p.next().unwrap()).expect("valid agent id");
            let dir = p.next().expect("dir").into();
            AgentCall { launch_id: None, agent, dir, session: p.next().map(str::to_string), profile: None }
        })
        .collect();
    let opts = LaunchOptions {
        destination: if a[2] == "window" { Destination::Window } else { Destination::Tab },
        arrangement: if a[3] == "tabs" { Arrangement::Tabs } else { Arrangement::Panes },
        layout: if a[4] == "stacked" { Layout::Stacked } else { Layout::Side },
        codex_first: true,
        first_pane_percent: 50,
        host_splits: std::env::var_os("PROBE_HOST_SPLITS").is_some(),
    };
    let env_n = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<usize>().ok());
    let watch = Watch {
        t0: Instant::now(),
        registered: Cell::new(0),
        cancel_after: env_n("PROBE_CANCEL_AFTER_REGISTERED"),
        interfere: std::env::var("PROBE_INTERFERE").ok().and_then(|v| {
            let (n, rest) = v.split_once(':')?;
            Some((n.parse().ok()?, rest.split(' ').map(str::to_string).collect()))
        }),
        pause_ms: env_n("PROBE_PAUSE_MS").unwrap_or(0) as u64,
        log: RefCell::new(Vec::new()),
    };
    let sp = Host { inner: SystemSpawner { paths: paths.clone() } };
    match launch_with_spawner(&calls, &paths, Some("probe"), &opts, Path::new(&a[1]), &sp, &watch) {
        Ok(r) => {
            watch.log.borrow().iter().for_each(|l| println!("{l}"));
            println!("launched={:?} failed={:?} states={:?} cancelled={}", r.launched, r.failed, r.states, r.cancelled);
        }
        Err(e) => println!("error={e}"),
    }
}
