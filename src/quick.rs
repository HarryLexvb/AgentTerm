//! Quick-launch decisions shared by the CLI, the dashboard and the command palette.
//!
//! Every quick action goes through the same checks as a normal resume: `resume_call` applies the directory, archive
//! and account rules, and nothing here ever picks a different session than the one asked for.
use crate::agents::{AgentAdapter, adapter_for};
use crate::domain::{AgentId, ResumeIssue, Session};
use crate::error::{Error, Result};
use crate::launch::AgentCall;
use crate::storage::{Filter, Store};
use std::path::PathBuf;

/// Outcome of "resume the last session of an agent".
#[derive(Clone, Debug)]
pub enum LastSession {
    /// The most recent session is safe to resume as is.
    Ready(Box<Session>),
    /// The most recent session exists but must not be resumed silently; `reason` says why.
    Blocked { session: Box<Session>, reason: String },
    /// The agent has no indexed session.
    None,
}

/// Why a session may not be resumed without the user's explicit decision (`None` = safe).
pub fn blocking_reason(adapters: &[Box<dyn AgentAdapter>], s: &Session) -> Option<String> {
    let adapter = adapter_for(adapters, s.agent)?;
    let profiles = adapter.discover_profiles();
    adapter.resume_issue(s, &profiles).map(|i| match i {
        ResumeIssue::UnknownOwnership { .. } => format!("{}; open it in the history view to confirm", crate::tui::app::describe_issue(&i)),
        other => crate::tui::app::describe_issue(&other),
    })
}

/// The most recent session of `agent`, judged by the regular resume rules. Never substitutes an older session.
pub fn last_session(store: &Store, adapters: &[Box<dyn AgentAdapter>], agent: AgentId) -> Result<LastSession> {
    let Some(s) = store.query(&Filter { agent: Some(agent), limit: 1, ..Default::default() })?.into_iter().next() else {
        return Ok(LastSession::None);
    };
    Ok(match blocking_reason(adapters, &s) {
        None => LastSession::Ready(Box::new(s)),
        Some(reason) => LastSession::Blocked { session: Box::new(s), reason },
    })
}

fn profile_arg(adapters: &[Box<dyn AgentAdapter>], s: &Session) -> Option<String> {
    let id = s.profile_id.as_ref()?;
    adapter_for(adapters, s.agent)?.discover_profiles().into_iter().find(|p| &p.id == id && p.config_dir.is_some()).map(|p| p.id)
}

/// Builds the launch call for resuming a session, applying every safety rule. `force` only confirms *uncertain*
/// situations (archived, unknown owner); a confirmed account mismatch is never overridable.
pub fn resume_call(store: &Store, adapters: &[Box<dyn AgentAdapter>], id: &str, cwd: Option<PathBuf>, force: bool) -> Result<AgentCall> {
    let s = store.find(id)?.ok_or_else(|| Error::Invalid(format!("no indexed session matches '{id}' (try `agentterm refresh`)")))?;
    let adapter = adapter_for(adapters, s.agent).ok_or(Error::AgentMissing(s.agent.label()))?;
    let profiles = adapter.discover_profiles();
    let mut dir = s.working_directory.clone();
    match adapter.resume_issue(&s, &profiles) {
        None => {}
        Some(ResumeIssue::MissingDirectory(d)) if cwd.is_none() => {
            return Err(Error::Invalid(format!(
                "the recorded directory no longer exists ({}); pass --cwd <dir> to choose a replacement",
                d.display()
            )));
        }
        Some(ResumeIssue::UnknownDirectory) if cwd.is_none() => {
            return Err(Error::Invalid("the working directory is unknown for this session; pass --cwd <dir>".into()));
        }
        Some(ResumeIssue::ArchivedSession) if !force => {
            return Err(Error::Invalid(
                "the session is archived and the agent's resume does not read archives; restore it in the agent first (--force to try anyway)".into(),
            ));
        }
        Some(ResumeIssue::ProfileMismatch { owner, active }) => {
            return Err(Error::Invalid(format!(
                "session is attributed to account '{owner}' but claude-swap reports '{active}' as active; AgentTerm never switches accounts and does not launch across accounts. Switch with claude-swap, then retry"
            )));
        }
        Some(ResumeIssue::UnknownOwnership { active }) if !force => {
            return Err(Error::Invalid(format!(
                "the session's account is unknown and would run under '{active}'; use --force to confirm that is correct"
            )));
        }
        Some(_) => {}
    }
    if let Some(c) = cwd {
        if dir.as_ref().is_none_or(|d| !d.is_dir()) {
            eprintln!(
                "note: resume compatibility is unknown when the original directory is replaced; the agent may not locate the session."
            );
        }
        dir = Some(c);
    }
    let dir = dir.ok_or_else(|| Error::Invalid("no working directory".into()))?;
    Ok(AgentCall { launch_id: None, agent: s.agent, dir, session: Some(s.native_id.clone()), profile: profile_arg(adapters, &s) })
}

/// Rejects a resume of a session that a verified launch is already running (unless `force`).
pub fn ensure_not_running(paths: &crate::platform::AppPaths, call: &AgentCall, force: bool) -> Result<()> {
    if force {
        return Ok(());
    }
    if let (Some(native), Ok(reg)) = (&call.session, crate::registry::Registry::open(paths)) {
        let live = reg.live_for_session(&crate::registry::SystemProbe, call.agent, native, crate::registry::now_secs()).unwrap_or_default();
        if let Some(l) = live.first() {
            return Err(Error::Invalid(format!(
                "this session is already {} from an earlier launch (launch id {}); use --force to launch it again",
                l.state.label(),
                l.launch_id
            )));
        }
    }
    Ok(())
}

/// Finds a saved workspace by exact id or (case-insensitive) name. Ambiguous names are an error, never a guess.
pub fn find_workspace<'a>(store: &'a crate::workspaces::WorkspaceStore, key: &str) -> Result<&'a crate::workspaces::Workspace> {
    if let Some(w) = store.get(key) {
        return Ok(w);
    }
    let named: Vec<_> = store.items.iter().filter(|w| w.name.eq_ignore_ascii_case(key)).collect();
    match named.as_slice() {
        [w] => Ok(w),
        [] => Err(Error::Invalid(format!("no saved workspace matches '{key}' (see `agentterm workspace list`)"))),
        many => Err(Error::Invalid(format!(
            "'{key}' names {} workspaces; use one of their ids: {}",
            many.len(),
            many.iter().map(|w| w.id.as_str()).collect::<Vec<_>>().join(", ")
        ))),
    }
}

/// Validates every slot of a workspace with the regular rules and returns the calls, or every reason it cannot launch.
pub fn workspace_calls(
    ws: &crate::workspaces::Workspace,
    store: &Store,
    adapters: &[Box<dyn AgentAdapter>],
    profiles: &[crate::domain::Profile],
) -> Result<Vec<AgentCall>> {
    let checked = crate::workspaces::check_workspace(ws, store, adapters, profiles);
    if checked.is_empty() {
        return Err(Error::Invalid("this workspace has no slots".into()));
    }
    let problems: Vec<String> =
        checked.iter().filter(|(_, s, _)| !s.is_ready()).map(|(a, s, _)| format!("{}: {}", a.label(), s.describe())).collect();
    if !problems.is_empty() {
        return Err(Error::Invalid(format!("workspace '{}' cannot launch: {}", ws.name, problems.join("; "))));
    }
    Ok(checked.into_iter().filter_map(|(_, _, c)| c).collect())
}
