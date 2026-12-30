//! Profile discovery. Never reads or stores credentials.
use crate::config::Config;
use crate::domain::{AgentId, Profile};
use crate::platform::home_dir;
use serde_json::Value;
use std::path::PathBuf;

/// Accounts known to claude-swap, read from its public sequence file only
/// (alias, organization id, active flag). Emails and tokens are ignored.
pub fn claude_swap_profiles() -> Vec<Profile> {
    let Some(path) = home_dir().map(|h| h.join(".claude-swap-backup").join("sequence.json")) else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    parse_swap_sequence(&text)
}

pub fn parse_swap_sequence(text: &str) -> Vec<Profile> {
    let Ok(v) = serde_json::from_str::<Value>(text) else { return Vec::new() };
    let active = v.get("activeAccountNumber").and_then(Value::as_i64);
    let mut out = Vec::new();
    if let Some(accts) = v.get("accounts").and_then(Value::as_object) {
        for (num, a) in accts {
            let org = a.get("organizationUuid").and_then(Value::as_str).map(str::to_string);
            let alias = a
                .get("alias")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("account{num}"));
            out.push(Profile {
                id: format!("claude_swap_{alias}"),
                agent: AgentId::CLAUDE,
                label: format!("{alias} (claude-swap #{num})"),
                config_dir: None,
                owner_key: org,
                active: num.parse::<i64>().ok() == active,
            });
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Profiles explicitly declared in config.toml for an agent.
pub fn configured_profiles(cfg: &Config, agent: AgentId) -> Vec<Profile> {
    cfg.profiles
        .iter()
        .filter(|(_, p)| AgentId::parse(&p.agent) == Some(agent))
        .map(|(id, p)| Profile {
            id: id.clone(),
            agent,
            label: p.label.clone().unwrap_or_else(|| id.clone()),
            config_dir: p.config_dir.clone(),
            owner_key: None,
            active: false,
        })
        .collect()
}

pub fn default_profile(agent: AgentId, home: Option<PathBuf>) -> Profile {
    Profile { id: format!("{}_default", agent.as_str()), agent, label: "default".into(), config_dir: home, owner_key: None, active: true }
}

/// Whether launching a session under a chosen profile is safe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Compat {
    Ok,
    /// Allowed after confirmation; the reason is shown to the user.
    Warn(String),
    /// Would fail or run under the wrong storage root; never launched.
    Block(String),
}

/// Rates `chosen` for a session attributed to `session_profile`. Organization metadata is attribution, not proof
/// of authentication, so a different claude-swap account is only ever a warning, never silently "fine".
pub fn launch_compat(session_profile: Option<&str>, chosen: &Profile, all: &[Profile]) -> Compat {
    let Some(owner_id) = session_profile else {
        return Compat::Warn("ownership of this session is unknown; it will run under the selected profile".into());
    };
    if owner_id == chosen.id {
        return Compat::Ok;
    }
    let owner = all.iter().find(|p| p.id == owner_id);
    let owner_label = owner.map(|p| p.label.clone()).unwrap_or_else(|| owner_id.to_string());
    let isolated = |p: &Profile| p.config_dir.is_some();
    if owner.is_some_and(isolated) || isolated(chosen) {
        return Compat::Block(format!(
            "this session is stored under profile '{owner_label}'; '{}' uses a different config directory and would not find it",
            chosen.label
        ));
    }
    if owner_id.starts_with("claude_swap_") && chosen.id.starts_with("claude_swap_") {
        return Compat::Block(format!(
            "this session is attributed to claude-swap account '{owner_label}', not '{}'; AgentTerm cannot switch accounts, so switch with claude-swap first",
            chosen.label
        ));
    }
    Compat::Warn(format!(
        "session was recorded under '{owner_label}', but '{}' would be used; AgentTerm never switches accounts, so the agent's current login applies",
        chosen.label
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prof(id: &str, dir: Option<&str>) -> Profile {
        Profile {
            id: id.into(),
            agent: AgentId::CLAUDE,
            label: id.into(),
            config_dir: dir.map(PathBuf::from),
            owner_key: None,
            active: false,
        }
    }

    #[test]
    fn compat_blocks_cross_root_launches_and_warns_otherwise() {
        let all = [prof("claude_default", None), prof("claude_swap_a", None), prof("claude_swap_b", None), prof("work", Some(r"D:\cc"))];
        assert_eq!(launch_compat(Some("claude_swap_a"), &all[1], &all), Compat::Ok);
        assert!(
            matches!(launch_compat(Some("claude_swap_a"), &all[2], &all), Compat::Block(_)),
            "two different swap accounts: confirmed mismatch"
        );
        assert!(matches!(launch_compat(Some("claude_swap_a"), &all[0], &all), Compat::Warn(_)));
        assert!(matches!(launch_compat(Some("claude_swap_a"), &all[3], &all), Compat::Block(_)), "separate config dir");
        assert!(matches!(launch_compat(Some("work"), &all[0], &all), Compat::Block(_)));
        assert!(matches!(launch_compat(Some("gone"), &all[0], &all), Compat::Warn(_)), "vanished owner profile: warn, not block");
        assert!(matches!(launch_compat(Some("gone"), &all[3], &all), Compat::Block(_)));
        assert!(matches!(launch_compat(None, &all[0], &all), Compat::Warn(_)));
    }

    #[test]
    fn parses_swap_sequence() {
        let t = r#"{"activeAccountNumber":2,"accounts":{"1":{"email":"a@b.c","organizationUuid":"org1","alias":"work"},"2":{"organizationUuid":"org2"}}}"#;
        let p = parse_swap_sequence(t);
        assert_eq!(p.len(), 2);
        let work = p.iter().find(|p| p.id == "claude_swap_work").unwrap();
        assert_eq!(work.owner_key.as_deref(), Some("org1"));
        assert!(!work.active);
        assert!(p.iter().find(|p| p.id == "claude_swap_account2").unwrap().active);
        assert!(!format!("{p:?}").contains("a@b.c"));
        assert!(parse_swap_sequence("not json").is_empty());
    }
}
