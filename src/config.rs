//! TOML configuration. Missing file means defaults; an invalid file is an error.
use crate::error::{Error, Result, io_err};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Index only session metadata; do not store message text.
    pub metadata_only: bool,
    /// Directory with declarative integration manifests (set from the config file's location; not a config key).
    #[serde(skip)]
    pub integrations_dir: Option<PathBuf>,
    pub agents: AgentsConfig,
    pub profiles: BTreeMap<String, ProfileConfig>,
    pub ui: UiConfig,
    pub sync: SyncConfig,
    pub terminal: TerminalConfig,
    pub projects: ProjectsConfig,
}

/// Presentation settings. Unknown theme or color-mode values fall back with a warning instead of failing startup.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    /// `agentterm-dark` (default), `midnight`, `dracula`, `nord` or `light`.
    pub theme: String,
    /// `auto`, `truecolor`, `ansi256`, `ansi16` or `none`.
    pub color_mode: String,
    /// Unicode symbols (true) or plain ASCII markers (false).
    pub show_icons: bool,
    /// `history` (default) or `dashboard`.
    pub startup_view: String,
    /// What Enter does on a session: `resume` (open it in a tab, default) or `split` (add it to the split workspace).
    pub enter_opens: String,
}

impl Default for UiConfig {
    fn default() -> Self {
        UiConfig {
            theme: "agentterm-dark".into(),
            color_mode: "auto".into(),
            show_icons: true,
            startup_view: "history".into(),
            enter_opens: "resume".into(),
        }
    }
}

/// Where and how launched agents appear in Windows Terminal.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TerminalConfig {
    /// `tab` (new tab in the current Windows Terminal window) or `window` (a new dedicated window).
    pub destination: String,
    /// For two-agent workspaces: `panes` (split one tab) or `tabs` (one tab per agent).
    pub arrangement: String,
    /// `codex-first` (left/top) or `claude-first`.
    pub pane_order: String,
    /// Share of the space given to the first pane, 20-80.
    pub split_percent: u8,
    /// Allow three or more split panes inside the current (host) window. Off by default: Windows Terminal cannot target
    /// a tab or pane, so switching tabs or panes while the panes open can send a split to the wrong place. A separate
    /// window (`destination = "window"`) and tabs are always safe.
    pub host_splits: bool,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        TerminalConfig {
            destination: "tab".into(),
            arrangement: "panes".into(),
            pane_order: "codex-first".into(),
            split_percent: 50,
            host_splits: false,
        }
    }
}

/// Project list behavior (recent projects are derived from the session index; nothing is written to projects).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProjectsConfig {
    /// How many recent projects the dashboard and project picker show (1-100).
    pub recent_limit: usize,
}

impl Default for ProjectsConfig {
    fn default() -> Self {
        ProjectsConfig { recent_limit: 20 }
    }
}

/// Live history synchronization.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SyncConfig {
    /// Watch the agent history directories and index changes automatically.
    pub live: bool,
    /// Quiet period before a burst of file events is indexed (50–10000 ms).
    pub debounce_ms: u64,
}

impl Default for SyncConfig {
    fn default() -> Self {
        SyncConfig { live: true, debounce_ms: 600 }
    }
}

/// `[agents.<id>]` tables. Codex and Claude keep their dedicated fields (legacy layout); every other id lands in
/// `others`, so configuration for tools that are not installed or not integrated yet survives load and save.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AgentsConfig {
    pub codex: AgentConfig,
    pub claude: AgentConfig,
    #[serde(flatten)]
    pub others: std::collections::BTreeMap<String, AgentConfig>,
}

impl AgentsConfig {
    pub fn get(&self, id: crate::domain::AgentId) -> Option<&AgentConfig> {
        match id.as_str() {
            "codex" => Some(&self.codex),
            "claude" => Some(&self.claude),
            other => self.others.get(other),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentConfig {
    /// Explicit executable path (otherwise resolved from PATH).
    pub executable: Option<PathBuf>,
    /// Storage root override: CODEX_HOME / CLAUDE_CONFIG_DIR for the default profile.
    pub home: Option<PathBuf>,
    /// `false` stops AgentTerm from launching this agent (histories stay visible). Default: enabled.
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileConfig {
    pub agent: String,
    pub label: Option<String>,
    /// Separate CODEX_HOME / CLAUDE_CONFIG_DIR for this profile.
    pub config_dir: Option<PathBuf>,
}

impl Config {
    pub fn parse(text: &str) -> Result<Config> {
        let cfg: Config = toml::from_str(text).map_err(|e| Error::Config(e.to_string()))?;
        cfg.validate()?;
        for name in cfg.agents.others.keys() {
            crate::domain::AgentId::new(name).map_err(|e| Error::Config(format!("[agents.{name}]: {e}")))?;
        }
        for (name, p) in &cfg.profiles {
            if !crate::domain::AgentId::parse(&p.agent).is_some_and(crate::domain::AgentId::is_builtin) {
                return Err(Error::Config(format!("profile '{name}' has unknown agent '{}'", p.agent)));
            }
        }
        Ok(cfg)
    }

    pub fn agent_enabled(&self, id: crate::domain::AgentId) -> bool {
        self.agents.get(id).and_then(|a| a.enabled).unwrap_or(true)
    }

    pub fn agent_executable(&self, id: crate::domain::AgentId) -> Option<PathBuf> {
        self.agents.get(id).and_then(|a| a.executable.clone()).filter(|p| !p.as_os_str().is_empty())
    }

    /// Strict checks for settings that change behavior (theme and color mode stay lenient on purpose).
    pub fn validate(&self) -> Result<()> {
        let one_of = |what: &str, v: &str, allowed: &[&str]| -> Result<()> {
            if allowed.contains(&v) { Ok(()) } else { Err(Error::Config(format!("{what} must be one of {}", allowed.join(", ")))) }
        };
        one_of("[ui] startup_view", &self.ui.startup_view, &["history", "dashboard"])?;
        one_of("[ui] enter_opens", &self.ui.enter_opens, &["resume", "split"])?;
        one_of("[terminal] destination", &self.terminal.destination, &["tab", "window"])?;
        one_of("[terminal] arrangement", &self.terminal.arrangement, &["panes", "tabs"])?;
        one_of("[terminal] pane_order", &self.terminal.pane_order, &["codex-first", "claude-first"])?;
        if !(20..=80).contains(&self.terminal.split_percent) {
            return Err(Error::Config("[terminal] split_percent must be between 20 and 80".into()));
        }
        if !(1..=100).contains(&self.projects.recent_limit) {
            return Err(Error::Config("[projects] recent_limit must be between 1 and 100".into()));
        }
        if !(50..=10_000).contains(&self.sync.debounce_ms) {
            return Err(Error::Config("[sync] debounce_ms must be between 50 and 10000".into()));
        }
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Config> {
        let integrations = path.parent().map(|d| d.join("integrations"));
        let mut cfg = match std::fs::read_to_string(path) {
            Ok(t) => Config::parse(&t)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(e) => return Err(io_err(format!("reading {}", path.display()))(e)),
        };
        cfg.integrations_dir = integrations;
        Ok(cfg)
    }
}

/// Sets `key = value` inside `[section]` (top level when `section` is `None`), creating the section or key when needed
/// and leaving every other line, comment and the file's line endings untouched. `value` is a TOML literal.
pub fn set_key(text: &str, section: Option<&str>, key: &str, value: &str) -> String {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let line_out = format!("{key} = {value}");
    let header = section.map(|s| format!("[{s}]"));
    let mut out: Vec<String> = Vec::new();
    let mut in_target = section.is_none(); // top-level keys precede the first table
    let (mut seen_section, mut done) = (section.is_none(), false);
    let insert_end = |out: &mut Vec<String>, line: &str| {
        let keep = out.iter().rposition(|l| !l.trim().is_empty()).map_or(0, |i| i + 1);
        out.insert(keep, line.to_string());
    };
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            if in_target && !done {
                insert_end(&mut out, &line_out);
                done = true;
            }
            in_target = header
                .as_deref()
                .is_some_and(|h| t.strip_prefix(h).is_some_and(|rest| rest.trim().is_empty() || rest.trim_start().starts_with('#')));
            seen_section |= in_target;
        } else if in_target && !done && !t.starts_with('#') && t.split('=').next().map(str::trim) == Some(key) && t.contains('=') {
            out.push(line_out.clone());
            done = true;
            continue;
        }
        out.push(line.to_string());
    }
    if !done {
        if in_target && seen_section {
            insert_end(&mut out, &line_out);
        } else if section.is_none() {
            // Top-level key with no tables before it: put it first so it is not captured by a table.
            let first_table = out.iter().position(|l| l.trim().starts_with('['));
            out.insert(first_table.unwrap_or(out.len()), line_out);
        } else if !seen_section {
            if out.last().is_some_and(|l| !l.trim().is_empty()) {
                out.push(String::new());
            }
            out.push(header.unwrap_or_default());
            out.push(line_out);
        }
    }
    let mut s = out.join(nl);
    s.push_str(nl);
    s
}

/// Writes `text` next to `path` and renames it into place; the previous file is kept as `<name>.bak`.
pub fn write_atomic(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io_err(format!("creating {}", dir.display())))?;
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text).map_err(io_err(format!("writing {}", tmp.display())))?;
    if path.exists() {
        let _ = std::fs::copy(path, path.with_extension("toml.bak"));
    }
    std::fs::rename(&tmp, path).map_err(io_err(format!("replacing {}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_profiles() {
        let c = Config::parse("metadata_only = true\n[profiles.claude_work]\nagent = \"claude\"\nconfig_dir = \"D:\\\\cc\"\n").unwrap();
        assert!(c.metadata_only);
        assert_eq!(c.profiles["claude_work"].agent, "claude");
    }

    #[test]
    fn ui_section_defaults_and_parses() {
        let d = Config::parse("").unwrap().ui;
        assert_eq!((d.theme.as_str(), d.color_mode.as_str(), d.show_icons), ("agentterm-dark", "auto", true));
        let c = Config::parse(
            "[ui]
theme = \"nord\"
color_mode = \"ansi256\"
show_icons = false
",
        )
        .unwrap()
        .ui;
        assert_eq!((c.theme.as_str(), c.color_mode.as_str(), c.show_icons), ("nord", "ansi256", false));
        assert!(
            Config::parse(
                "[ui]
bogus = 1
"
            )
            .is_err()
        );
    }

    #[test]
    fn new_sections_default_validate_and_reject_bad_values() {
        let c = Config::parse("").unwrap();
        assert_eq!((c.terminal.destination.as_str(), c.terminal.split_percent, c.ui.startup_view.as_str()), ("tab", 50, "history"));
        for bad in [
            "[terminal]\nsplit_percent = 5\n",
            "[terminal]\ndestination = \"x\"\n",
            "[ui]\nstartup_view = \"x\"\n",
            "[projects]\nrecent_limit = 0\n",
            "[sync]\ndebounce_ms = 1\n",
        ] {
            assert!(Config::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn set_key_preserves_comments_sections_and_line_endings() {
        let src = "# top comment\nmetadata_only = false\n\n[ui]\n# keep\ntheme = \"nord\"\n\n[sync]\nlive = true\n";
        let a = set_key(src, Some("ui"), "show_icons", "false");
        assert!(a.contains("# keep") && a.contains("show_icons = false") && a.contains("[sync]\nlive = true"), "{a}");
        assert!(Config::parse(&a).is_ok());
        let b = set_key(&a, Some("ui"), "theme", "\"light\"");
        assert_eq!(b.matches("theme").count(), 1);
        let c = set_key(src, None, "metadata_only", "true");
        assert!(c.starts_with("# top comment\nmetadata_only = true\n"), "{c}");
        let d = set_key("[ui]\ntheme = \"nord\"\n", None, "metadata_only", "true");
        assert!(d.starts_with("metadata_only = true\n[ui]"), "top-level key goes before tables: {d}");
        assert!(Config::parse(&d).unwrap().metadata_only);
        let e = set_key("a = 1\r\n", Some("terminal"), "split_percent", "40");
        assert_eq!(e, "a = 1\r\n\r\n[terminal]\r\nsplit_percent = 40\r\n");
        assert!(Config::parse(&set_key("", Some("terminal"), "destination", "\"window\"")).is_ok());
    }

    #[test]
    fn write_atomic_keeps_a_backup() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        write_atomic(&p, "a = 1\n").unwrap();
        write_atomic(&p, "b = 2\n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "b = 2\n");
        assert_eq!(std::fs::read_to_string(p.with_extension("toml.bak")).unwrap(), "a = 1\n");
    }

    #[test]
    fn rejects_bad_agent_and_unknown_keys() {
        assert!(Config::parse("[profiles.x]\nagent = \"gemini\"\n").is_err());
        assert!(Config::parse("bogus = 1\n").is_err());
        assert!(Config::parse("").is_ok());
    }
}
