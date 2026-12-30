//! Editable settings: validation and comment-preserving persistence, independent of the UI.
//!
//! Every change is validated, applied to the existing file text with `config::set_key` (comments and
//! unrelated keys are untouched), re-parsed as a whole, and written atomically. An invalid current
//! file is never overwritten.

use crate::config::{self, Config};
use crate::error::{Error, Result};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    StartupView,
    EnterOpens,
    Theme,
    ColorMode,
    Icons,
    LiveSync,
    MetadataOnly,
    Destination,
    Arrangement,
    PaneOrder,
    SplitPercent,
    CodexExe,
    ClaudeExe,
    RecentLimit,
}

pub const ALL: [Setting; 14] = [
    Setting::StartupView,
    Setting::Theme,
    Setting::ColorMode,
    Setting::Icons,
    Setting::LiveSync,
    Setting::MetadataOnly,
    Setting::Destination,
    Setting::Arrangement,
    Setting::PaneOrder,
    Setting::SplitPercent,
    Setting::CodexExe,
    Setting::ClaudeExe,
    Setting::RecentLimit,
    Setting::EnterOpens,
];

pub enum Kind {
    Choice(&'static [&'static str]),
    Bool,
    Int(u32, u32),
    /// Path of an existing file.
    File,
}

impl Setting {
    pub fn label(self) -> &'static str {
        match self {
            Setting::StartupView => "Startup view",
            Setting::EnterOpens => "Enter opens",
            Setting::Theme => "Theme",
            Setting::ColorMode => "Color mode",
            Setting::Icons => "Unicode icons",
            Setting::LiveSync => "Live sync",
            Setting::MetadataOnly => "Metadata only",
            Setting::Destination => "Launch destination",
            Setting::Arrangement => "Two-agent arrangement",
            Setting::PaneOrder => "Pane order",
            Setting::SplitPercent => "First pane share %",
            Setting::CodexExe => "Codex executable",
            Setting::ClaudeExe => "Claude executable",
            Setting::RecentLimit => "Recent projects shown",
        }
    }

    pub fn kind(self) -> Kind {
        match self {
            Setting::StartupView => Kind::Choice(&["history", "dashboard"]),
            Setting::EnterOpens => Kind::Choice(&["resume", "split"]),
            Setting::Theme => Kind::Choice(&["agentterm-dark", "midnight", "dracula", "nord", "light"]),
            Setting::ColorMode => Kind::Choice(&["auto", "truecolor", "ansi256", "ansi16", "none"]),
            Setting::Destination => Kind::Choice(&["tab", "window"]),
            Setting::Arrangement => Kind::Choice(&["panes", "tabs"]),
            Setting::PaneOrder => Kind::Choice(&["codex-first", "claude-first"]),
            Setting::Icons | Setting::LiveSync | Setting::MetadataOnly => Kind::Bool,
            Setting::SplitPercent => Kind::Int(20, 80),
            Setting::RecentLimit => Kind::Int(1, 100),
            Setting::CodexExe | Setting::ClaudeExe => Kind::File,
        }
    }

    /// Whether a saved change only takes effect after AgentTerm is restarted.
    pub fn restart_required(self) -> bool {
        matches!(
            self,
            Setting::StartupView
                | Setting::ColorMode
                | Setting::Icons
                | Setting::LiveSync
                | Setting::MetadataOnly
                | Setting::CodexExe
                | Setting::ClaudeExe
        )
    }

    fn target(self) -> (Option<&'static str>, &'static str) {
        match self {
            Setting::StartupView => (Some("ui"), "startup_view"),
            Setting::EnterOpens => (Some("ui"), "enter_opens"),
            Setting::Theme => (Some("ui"), "theme"),
            Setting::ColorMode => (Some("ui"), "color_mode"),
            Setting::Icons => (Some("ui"), "show_icons"),
            Setting::LiveSync => (Some("sync"), "live"),
            Setting::MetadataOnly => (None, "metadata_only"),
            Setting::Destination => (Some("terminal"), "destination"),
            Setting::Arrangement => (Some("terminal"), "arrangement"),
            Setting::PaneOrder => (Some("terminal"), "pane_order"),
            Setting::SplitPercent => (Some("terminal"), "split_percent"),
            Setting::CodexExe => (Some("agents.codex"), "executable"),
            Setting::ClaudeExe => (Some("agents.claude"), "executable"),
            Setting::RecentLimit => (Some("projects"), "recent_limit"),
        }
    }

    /// Current value as the text a user would type.
    pub fn current(self, c: &Config) -> String {
        let b = |v: bool| if v { "true" } else { "false" }.to_string();
        match self {
            Setting::StartupView => c.ui.startup_view.clone(),
            Setting::EnterOpens => c.ui.enter_opens.clone(),
            Setting::Theme => c.ui.theme.clone(),
            Setting::ColorMode => c.ui.color_mode.clone(),
            Setting::Icons => b(c.ui.show_icons),
            Setting::LiveSync => b(c.sync.live),
            Setting::MetadataOnly => b(c.metadata_only),
            Setting::Destination => c.terminal.destination.clone(),
            Setting::Arrangement => c.terminal.arrangement.clone(),
            Setting::PaneOrder => c.terminal.pane_order.clone(),
            Setting::SplitPercent => c.terminal.split_percent.to_string(),
            Setting::CodexExe => c.agents.codex.executable.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
            Setting::ClaudeExe => c.agents.claude.executable.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
            Setting::RecentLimit => c.projects.recent_limit.to_string(),
        }
    }

    /// Next value when cycling a choice or boolean (`step` = 1 or -1). Other kinds return `None`.
    pub fn cycle(self, current: &str, step: isize) -> Option<String> {
        match self.kind() {
            Kind::Choice(opts) => {
                let i = opts.iter().position(|o| *o == current).unwrap_or(0) as isize;
                Some(opts[(i + step).rem_euclid(opts.len() as isize) as usize].to_string())
            }
            Kind::Bool => Some(if current == "true" { "false" } else { "true" }.to_string()),
            _ => None,
        }
    }

    /// Validates `value` and returns the TOML literal to store.
    pub fn literal(self, value: &str) -> Result<String> {
        let value = value.trim();
        let bad = |m: String| Err(Error::Invalid(m));
        match self.kind() {
            Kind::Choice(opts) => {
                if opts.contains(&value) {
                    Ok(format!("\"{value}\""))
                } else {
                    bad(format!("{} must be one of: {}", self.label(), opts.join(", ")))
                }
            }
            Kind::Bool => match value {
                "true" | "false" => Ok(value.to_string()),
                _ => bad(format!("{} must be true or false", self.label())),
            },
            Kind::Int(lo, hi) => match value.parse::<u32>() {
                Ok(n) if (lo..=hi).contains(&n) => Ok(n.to_string()),
                _ => bad(format!("{} must be a whole number from {lo} to {hi}", self.label())),
            },
            Kind::File => {
                if value.is_empty() || value.chars().any(|c| c.is_control() || c == '\'') {
                    return bad(format!("{} needs a path to an existing file", self.label()));
                }
                if !Path::new(value).is_file() {
                    return bad(format!("{value} is not an existing file"));
                }
                Ok(format!("'{value}'"))
            }
        }
    }
}

/// Text of the config file after setting `s = value`, or an error. Pure: nothing is written.
pub fn apply(text: &str, s: Setting, value: &str) -> Result<String> {
    Config::parse(text).map_err(|e| Error::Config(format!("the config file has errors and was left untouched: {e}")))?;
    let lit = s.literal(value)?;
    let (section, key) = s.target();
    let updated = config::set_key(text, section, key, &lit);
    Config::parse(&updated).map_err(|e| Error::Config(format!("refusing to write an invalid config: {e}")))?;
    Ok(updated)
}

/// Text of the config after setting `[agents.<id>] key = literal` (comments and unrelated tables stay as written).
pub fn apply_agent(text: &str, id: crate::domain::AgentId, key: &str, literal: &str) -> Result<String> {
    Config::parse(text).map_err(|e| Error::Config(format!("the config file has errors and was left untouched: {e}")))?;
    let section = format!("agents.{}", id.as_str());
    let updated = config::set_key(text, Some(&section), key, literal);
    Config::parse(&updated).map_err(|e| Error::Config(format!("refusing to write an invalid config: {e}")))?;
    Ok(updated)
}

/// Writes `enabled` for an agent. Only AgentTerm's own configuration changes.
pub fn save_agent_enabled(path: &Path, id: crate::domain::AgentId, enabled: bool) -> Result<Config> {
    save_agent(path, id, "enabled", if enabled { "true" } else { "false" })
}

/// Writes an explicit executable path for an agent; an empty path clears it. The file must exist.
pub fn save_agent_executable(path: &Path, id: crate::domain::AgentId, exe: &str) -> Result<Config> {
    let exe = exe.trim();
    if exe.is_empty() {
        return save_agent(path, id, "executable", "''");
    }
    if exe.chars().any(|c| c.is_control() || c == '\'') || !Path::new(exe).is_file() {
        return Err(Error::Invalid(format!("{exe} is not an existing file")));
    }
    save_agent(path, id, "executable", &format!("'{exe}'"))
}

fn save_agent(path: &Path, id: crate::domain::AgentId, key: &str, literal: &str) -> Result<Config> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(crate::error::io_err(format!("reading {}", path.display()))(e)),
    };
    let updated = apply_agent(&text, id, key, literal)?;
    config::write_atomic(path, &updated)?;
    Config::parse(&updated)
}

/// Validate, then write atomically. Returns the reloaded configuration.
pub fn save(path: &Path, s: Setting, value: &str) -> Result<Config> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(crate::error::io_err(format!("reading {}", path.display()))(e)),
    };
    let updated = apply(&text, s, value)?;
    config::write_atomic(path, &updated)?;
    Config::parse(&updated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting_round_trips_through_apply() {
        let exe = std::env::current_exe().unwrap();
        for s in ALL {
            let v = match s.kind() {
                Kind::Choice(o) => o[o.len() - 1].to_string(),
                Kind::Bool => "false".into(),
                Kind::Int(lo, _) => lo.to_string(),
                Kind::File => exe.display().to_string(),
            };
            let t = apply("", s, &v).unwrap_or_else(|e| panic!("{s:?}: {e}"));
            let c = Config::parse(&t).unwrap();
            assert_eq!(s.current(&c), v, "{s:?}");
        }
    }

    #[test]
    fn comments_and_unrelated_keys_survive() {
        let src = "# my notes\nmetadata_only = false\n\n[ui]\n# keep me\ntheme = \"nord\"\n\n[profiles.w]\nagent = \"claude\"\n";
        let t = apply(src, Setting::Destination, "window").unwrap();
        assert!(t.contains("# my notes") && t.contains("# keep me") && t.contains("theme = \"nord\"") && t.contains("[profiles.w]"));
        assert_eq!(Config::parse(&t).unwrap().terminal.destination, "window");
        let t2 = apply(&t, Setting::MetadataOnly, "true").unwrap();
        assert!(Config::parse(&t2).unwrap().metadata_only);
    }

    #[test]
    fn invalid_values_are_rejected() {
        assert!(apply("", Setting::SplitPercent, "10").is_err());
        assert!(apply("", Setting::SplitPercent, "abc").is_err());
        assert!(apply("", Setting::Destination, "floating").is_err());
        assert!(apply("", Setting::LiveSync, "yes").is_err());
        assert!(apply("", Setting::CodexExe, "Z:\\definitely\\missing.exe").is_err());
        assert!(apply("", Setting::CodexExe, "it's").is_err());
    }

    #[test]
    fn an_invalid_config_is_never_overwritten() {
        let d = std::env::temp_dir().join(format!("at-settings-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("config.toml");
        std::fs::write(&p, "this is = not [valid").unwrap();
        assert!(save(&p, Setting::Theme, "nord").is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "this is = not [valid");
        let ok = d.join("fresh.toml");
        let c = save(&ok, Setting::Theme, "nord").unwrap();
        assert_eq!(c.ui.theme, "nord");
        save(&ok, Setting::Theme, "dracula").unwrap();
        assert!(ok.with_extension("toml.bak").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cycling_wraps_and_marks_restart() {
        assert_eq!(Setting::Destination.cycle("tab", 1).as_deref(), Some("window"));
        assert_eq!(Setting::Destination.cycle("tab", -1).as_deref(), Some("window"));
        assert_eq!(Setting::LiveSync.cycle("true", 1).as_deref(), Some("false"));
        assert!(Setting::SplitPercent.cycle("50", 1).is_none());
        assert!(Setting::LiveSync.restart_required() && !Setting::Theme.restart_required() && !Setting::Destination.restart_required());
    }
}
