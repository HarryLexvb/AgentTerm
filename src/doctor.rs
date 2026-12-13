//! `agentterm doctor`: concise diagnostics. Never prints secrets or conversation text.
use crate::agents::AgentAdapter;
use crate::config::Config;
use crate::platform::AppPaths;
use crate::storage::Store;
use std::fmt::Write;
use std::process::Command;

fn version_of(exe: &std::path::Path) -> String {
    Command::new(exe)
        .arg("--version")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

pub fn report(paths: &AppPaths, cfg_result: &crate::error::Result<Config>, adapters: &[Box<dyn AgentAdapter>]) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "AgentTerm {} doctor", crate::VERSION);
    let _ = writeln!(o, "\n[paths]");
    let _ = writeln!(
        o,
        "config file : {}{}",
        paths.config_file.display(),
        if paths.config_file.exists() { "" } else { " (not present; defaults in use)" }
    );
    let _ = writeln!(o, "data dir    : {}", paths.data_dir.display());
    match cfg_result {
        Ok(c) => {
            let _ = writeln!(o, "config      : OK (metadata_only = {}, {} custom profile(s))", c.metadata_only, c.profiles.len());
            let (theme, warning) = crate::tui::theme::from_config(&c.ui, |k| std::env::var(k).ok());
            let _ = writeln!(o, "ui          : theme {}, color mode {:?}, icons {}", theme.id.slug(), theme.mode, theme.icons);
            if let Some(w) = warning {
                let _ = writeln!(o, "ui warning  : {w}");
            }
        }
        Err(e) => {
            let _ = writeln!(o, "config      : PROBLEM - {e}");
        }
    }
    let _ = writeln!(o, "\n[agents]");
    for a in adapters {
        let label = a.kind().label();
        match a.detect_installation().executable {
            Some(exe) => {
                let _ = writeln!(o, "{label:<7}: {} ({})", exe.display(), version_of(&exe));
                for issue in a.validate_capabilities() {
                    let _ = writeln!(o, "         compatibility issue: {issue}");
                }
            }
            None => {
                let note = if a.capabilities().contains(&crate::agents::Capability::DiscoverSessions) {
                    " (sessions can still be browsed)"
                } else {
                    ""
                };
                let _ = writeln!(o, "{label:<7}: NOT FOUND on PATH{note}");
            }
        }
        for r in a.storage_roots() {
            let _ = writeln!(
                o,
                "         storage {}: {}{}",
                if r.archived { "(archived)" } else { "" },
                r.path.display(),
                if r.path.is_dir() { "" } else { "  [missing]" }
            );
        }
        for p in a.discover_profiles() {
            let _ = writeln!(o, "         profile {}{}", p.id, if p.active { " [active]" } else { "" });
        }
    }
    let _ = writeln!(o, "\n[discovery] (read-only: PATH and configured paths, version probes only)");
    {
        let cfg = cfg_result.as_ref().cloned().unwrap_or_default();
        let functional: Vec<_> = adapters.iter().map(|a| (a.kind(), a.capabilities())).collect();
        let prefs = |id: crate::domain::AgentId| crate::discovery::AgentPrefs {
            executable: cfg.agent_executable(id),
            enabled: cfg.agent_enabled(id),
        };
        let inp = crate::discovery::Inputs {
            catalog: crate::discovery::CATALOG,
            prefs: &prefs,
            functional: crate::discovery::Functional(&functional),
            env: crate::discovery::SearchEnv::from_process(),
            limits: crate::discovery::Limits::default(),
            previous: &[],
            now: crate::registry::now_secs(),
        };
        let (reports, _) = crate::discovery::discover(&inp, &Default::default(), &std::sync::atomic::AtomicBool::new(false));
        for r in reports {
            let _ = writeln!(
                o,
                "{:<19}: {}{}{} [{}{}]",
                r.display,
                r.install.label(),
                r.version.as_ref().map(|v| format!(" {v}")).unwrap_or_default(),
                r.exe.as_ref().map(|p| format!(" ({})", p.display())).unwrap_or_default(),
                r.mode(),
                if r.enabled { "" } else { ", disabled" }
            );
        }
    }
    let _ = writeln!(o, "\n[terminal]");
    match crate::launch::wt_path() {
        Some(p) => {
            let _ = writeln!(o, "Windows Terminal: {}", p.display());
        }
        None => {
            let _ = writeln!(o, "Windows Terminal: not found (agents will open in separate console windows)");
        }
    }
    if let Ok(c) = cfg_result
        && let Some(dir) = &c.integrations_dir
    {
        let entries = crate::manifest::load_dir(dir);
        if !entries.is_empty() {
            let _ = writeln!(o, "\n[integrations] {}", dir.display());
            for e in entries {
                let name = e.file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let id = e.manifest.as_ref().map(|m| m.id.as_str()).unwrap_or("?");
                let _ = writeln!(o, "{id:<12}: {name} - {:?}", e.status);
            }
        }
    }
    let _ = writeln!(o, "\n[index]");
    match Store::open(paths) {
        Ok(store) => {
            let health = store.health().unwrap_or_else(|e| e.to_string());
            let (c, cl) = store.counts().unwrap_or((0, 0));
            let _ = writeln!(o, "database    : {health}");
            let _ = writeln!(o, "sessions    : {c} Codex, {cl} Claude");
            let _ = writeln!(o, "indexed msgs: {}", store.indexed_message_count().unwrap_or(0));
            if c + cl == 0 {
                let _ = writeln!(o, "hint        : run `agentterm refresh` to build the index");
            }
            let _ = writeln!(o, "\n[history parity] (read-only; counts only, never conversation content)");
            let quarantined = crate::quarantine::list(&paths.data_dir.join("trash"));
            for a in adapters {
                let indexed = store.native_ids(a.kind()).unwrap_or_default();
                // Files on disk: what the adapter lists as conversations vs everything under its roots.
                let found = a.discover_sessions().len();
                let mut everything = Vec::new();
                for root in a.storage_roots() {
                    crate::agents::walk_sessions(&root.path, 8, a.reads_zstd(), &mut everything);
                }
                if everything.is_empty() && found == 0 && a.native_audit().is_none() {
                    continue;
                }
                let by_location = everything.len().saturating_sub(found);
                let q = quarantined.iter().filter(|r| r.agent == a.kind().as_str()).count();
                let _ = writeln!(o, "{}:", a.display_name());
                let _ = writeln!(
                    o,
                    "  local files {found} (+{by_location} internal/sidecar files excluded by location) | indexed {} | not indexed as conversations {}",
                    indexed.len(),
                    found.saturating_sub(indexed.len())
                );
                match a.native_audit() {
                    Some(audit) => {
                        let c = audit.compare(&indexed);
                        let _ = writeln!(
                            o,
                            "  native records {} ({}): subagent excluded {}, archived {}, no local file {}, no user prompt (not indexed) {}, UNEXPLAINED {}, indexed but not native {}",
                            c.native_total, audit.source, c.subagent, c.archived, c.no_local_file, c.no_prompt, c.not_indexed, c.index_only
                        );
                        let _ = writeln!(
                            o,
                            "  native picker: not verifiable read-only (its visibility rules are not published); native records above are the closest comparison"
                        );
                    }
                    None => {
                        let _ = writeln!(
                            o,
                            "  native records: none (this agent has no metadata store; its conversation files are the history)"
                        );
                    }
                }
                let _ = writeln!(o, "  quarantined (recoverable with `agentterm quarantine`): {q}");
            }
        }
        Err(e) => {
            let _ = writeln!(o, "database    : PROBLEM - {e}");
        }
    }
    o
}
