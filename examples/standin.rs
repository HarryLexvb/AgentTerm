//! Harmless stand-in for an agent CLI, used by the Windows Terminal probes through the real `agentterm __run` wrapper
//! (configured as `[agents.<id>] executable`). It never talks to a network or an account: it logs what it was started
//! with to `$STANDIN_LOG\<pid>.log`, waits, and exits. The agent name comes from its own file name
//! (`standin_codex.exe` -> `codex`).
//! Env: STANDIN_TRANSCRIPT (print that many lines of fake prior conversation), STANDIN_LOG (required), STANDIN_SECS (default 25), STANDIN_PROBE (echoed back to prove environment inheritance).
//! A working directory whose name contains `short` runs 4 s; one containing `fail` exits with code 7 after 1 s.
use std::io::Write;

fn ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

fn main() {
    let exe = std::env::current_exe().unwrap_or_default();
    let agent = exe.file_stem().map(|s| s.to_string_lossy().replace("standin_", "")).unwrap_or_default();
    let cwd = std::env::current_dir().unwrap_or_default();
    let leaf = cwd.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let log = std::env::var_os("STANDIN_LOG").map(std::path::PathBuf::from);
    let path = log.map(|d| d.join(format!("{}.log", std::process::id())));
    let write = |line: String| {
        if let Some(p) = &path
            && let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p)
        {
            let _ = writeln!(f, "{line}");
        }
    };
    write(format!("agent={agent}"));
    write(format!("args={}", args.join(" ")));
    write(format!("cwd={}", cwd.display()));
    write(format!("probe={}", std::env::var("STANDIN_PROBE").unwrap_or_default()));
    write(format!("t={}", ms()));
    // STANDIN_TRANSCRIPT=<n>: print n lines of "previous conversation" first (scrollback check), then a marker.
    if let Some(n) = std::env::var("STANDIN_TRANSCRIPT").ok().and_then(|v| v.parse::<u32>().ok()) {
        for i in 1..=n.min(500) {
            println!("prior transcript line {i:03}");
        }
        println!("PRIOR-END {agent}");
    }
    let secs: u64 = std::env::var("STANDIN_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(25);
    let (secs, code) = if leaf.contains("fail") {
        (1, 7)
    } else if leaf.contains("short") {
        (4, 0)
    } else {
        (secs, 0)
    };
    std::thread::sleep(std::time::Duration::from_secs(secs));
    write(format!("end={}", ms()));
    std::process::exit(code);
}
