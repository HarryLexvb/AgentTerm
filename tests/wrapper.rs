//! The `__run` wrapper against a stand-in agent: process identity is recorded, Running is only reported while
//! the real process exists, and the exit code is kept. Windows only (the stand-in is a `.cmd` file).
#![cfg(windows)]
use agentterm::platform::AppPaths;
use agentterm::registry::{Launch, LaunchState, Registry, SystemProbe, now_secs};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn standin(dir: &Path, body: &str) -> std::path::PathBuf {
    let p = dir.join("fake-codex.cmd");
    std::fs::write(&p, format!("@echo off\r\n{body}\r\n")).unwrap();
    p
}

fn wrapper(home: &Path, dir: &Path, id: &str) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_agentterm"));
    c.env("AGENTTERM_HOME", home).args(["__run", "--agent=codex", &format!("--dir={}", dir.display()), &format!("--launch-id={id}")]);
    c
}

#[test]
fn wrapper_records_running_then_exited_with_exit_code() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let workdir = tmp.path().join("work dir ünï & x");
    std::fs::create_dir_all(&workdir).unwrap();
    let agent = standin(tmp.path(), "ping -n 4 127.0.0.1 >nul\r\nexit /b 7");
    std::fs::write(home.join("config.toml"), format!("[agents.codex]\nexecutable = '{}'\n", agent.display())).unwrap();
    let paths = AppPaths { config_file: home.join("config.toml"), data_dir: home.join("data") };
    let reg = Registry::open(&paths).unwrap();
    let id = "0123456789abcdef";
    reg.insert(&Launch::starting(id.into(), agentterm::domain::AgentId::CODEX, &workdir, None, None, now_secs())).unwrap();
    assert_eq!(reg.evaluate(&SystemProbe, now_secs()).unwrap()[0].state, LaunchState::Starting, "launch alone is not Running");

    let mut child = wrapper(&home, &workdir, id).spawn().unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    let mut saw_running = false;
    while Instant::now() < end && child.try_wait().unwrap().is_none() {
        let l = &reg.evaluate(&SystemProbe, now_secs()).unwrap()[0];
        if l.state == LaunchState::LauncherRunning {
            assert!(l.shim && l.agent_pid.is_some() && l.agent_created.is_some() && l.wrapper_pid.is_some());
            saw_running = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(saw_running, "a .cmd shim is reported as Launcher running (its child is only plumbing), never as the agent Running");
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(7), "wrapper forwards the agent's exit code");
    let l = reg.get(id).unwrap().unwrap();
    assert_eq!((l.state, l.exit_code), (LaunchState::Exited, Some(7)));
}

#[test]
fn wrapper_ignores_invalid_launch_ids_and_still_runs_the_agent() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let agent = standin(tmp.path(), "exit /b 3");
    std::fs::write(home.join("config.toml"), format!("[agents.codex]\nexecutable = '{}'\n", agent.display())).unwrap();
    let st = wrapper(&home, tmp.path(), "../../evil;calc").status().unwrap();
    assert_eq!(st.code(), Some(3));
    let reg = Registry::open(&AppPaths { config_file: home.join("config.toml"), data_dir: home.join("data") }).unwrap();
    assert_eq!(reg.count().unwrap(), 0, "no record is created for an invalid id");
}

#[test]
fn wrapper_resolves_the_real_agent_process_below_a_cmd_shim() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    // `choice` is a real, non-shell executable: it plays the interpreter/agent below the shim.
    let real = tmp.path().join("agentprobe.exe");
    std::fs::copy(r"C:/Windows/System32/PING.EXE", &real).unwrap();
    let agent = standin(tmp.path(), &format!("\"{}\" -n 7 127.0.0.1 >nul", real.display()));
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[agents.codex]
executable = '{}'
",
            agent.display()
        ),
    )
    .unwrap();
    let paths = AppPaths { config_file: home.join("config.toml"), data_dir: home.join("data") };
    let reg = Registry::open(&paths).unwrap();
    let id = "00112233445566ff";
    reg.insert(&Launch::starting(id.into(), agentterm::domain::AgentId::CODEX, tmp.path(), None, None, now_secs())).unwrap();
    let mut child = wrapper(&home, tmp.path(), id).spawn().unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    let mut resolved = None;
    while Instant::now() < end && child.try_wait().unwrap().is_none() {
        let l = reg.evaluate(&SystemProbe, now_secs()).unwrap().remove(0);
        if l.state == LaunchState::Running {
            resolved = Some(l);
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let l = resolved.expect("the process below the shim was identified");
    assert!(!l.shim && l.shim_pid.is_some() && l.agent_pid != l.shim_pid, "{l:?}");
    let _ = child.wait();
    assert_eq!(reg.get(id).unwrap().unwrap().state, LaunchState::Exited);
}
