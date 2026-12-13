use agentterm::agents::{AgentAdapter, build_adapters};
use agentterm::config::Config;
use agentterm::domain::{AgentId, Session, format_utc};
use agentterm::error::{Error, Result};
use agentterm::launch::{self, AgentCall};
use agentterm::platform::AppPaths;
use agentterm::quick::{ensure_not_running, resume_call};
use agentterm::storage::{Filter, Store};
use agentterm::tui::app::View;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "agentterm", version, about = "Local-first session manager for Codex CLI and Claude Code")]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    /// Color theme for this run: agentterm-dark, midnight, dracula, nord, light
    #[arg(long, global = true, value_name = "THEME")]
    theme: Option<String>,
    /// Disable all colors for this run (monochrome)
    #[arg(long, global = true)]
    no_color: bool,
    /// Name of the Windows Terminal window hosting this AgentTerm (set by the installer shortcut); launches open tabs there.
    #[arg(long, global = true, value_name = "NAME", hide = true)]
    host_window: Option<String>,
}

#[derive(Subcommand)]
enum WorkspaceAction {
    /// List saved workspaces
    List,
    /// Open a saved workspace by id or name (same validation as the Workspaces view)
    Open {
        workspace: String,
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum ProjectsAction {
    /// Mark a project directory as a favorite (use --off to clear)
    Favorite {
        dir: PathBuf,
        #[arg(long)]
        off: bool,
    },
    /// Set a display alias for a project directory (empty text clears it)
    Alias { dir: PathBuf, text: String },
}

#[derive(Subcommand)]
enum QuarantineCmd {
    /// Show every recoverable conversation, its original place and whether it can be restored
    List,
    /// Restore a deletion batch (or one conversation with --id). Without --yes only the preview is printed
    Restore {
        batch: String,
        /// Internal session id: restore only this conversation of the batch
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum IntegrationsCmd {
    /// Show every manifest, its status and what it would run
    List,
    /// Approve a manifest and the executable it resolves to. Without --yes only the exact command is shown
    Approve {
        id: String,
        #[arg(long)]
        yes: bool,
    },
    /// Withdraw an approval (the manifest file is kept)
    Revoke { id: String },
}

#[derive(Subcommand)]
enum Cmd {
    /// Open the unified history (all agents)
    History {
        /// Print a plain-text list instead of opening the TUI
        #[arg(long)]
        plain: bool,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Open the Codex history
    Codex {
        #[arg(long)]
        plain: bool,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Open the Claude Code history
    Claude {
        #[arg(long)]
        plain: bool,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Search conversations (titles, projects, ids, dates, message text)
    Search {
        query: String,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Open the dashboard (quick actions, recent sessions and projects)
    Dashboard,
    /// Resume the most recent session of an agent, if it is safe to resume
    Last {
        agent: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Delete original local conversation records. Exactly one scope: --id, --project, --agent or --all-of.
    /// Without --yes only the preview is printed. Local files only; remote copies are never touched.
    #[command(name = "delete-history")]
    DeleteHistory {
        /// Session internal id or native id (repeatable)
        #[arg(long = "id")]
        ids: Vec<String>,
        /// Every conversation recorded for this project directory
        #[arg(long)]
        project: Option<PathBuf>,
        /// Every conversation of this agent (codex or claude)
        #[arg(long)]
        agent: Option<String>,
        /// Limit --agent to one profile id
        #[arg(long)]
        profile: Option<String>,
        /// Every conversation of these agents (comma separated, explicit)
        #[arg(long, value_delimiter = ',')]
        all_of: Vec<String>,
        /// Remove the files instead of moving them to AgentTerm's trash folder (not recoverable)
        #[arg(long)]
        permanent: bool,
        /// Execute the plan (otherwise preview only)
        #[arg(long)]
        yes: bool,
        /// State that every affected agent is closed (needed when AgentTerm cannot verify it; running agents always block bulk deletion)
        #[arg(long)]
        agents_closed: bool,
        /// Typed confirmation phrase for bulk deletions, exactly as shown in the preview (e.g. "DELETE 12")
        #[arg(long)]
        confirm: Option<String>,
    },
    /// List projects (from the session index) and manage favorites and aliases
    Projects {
        #[command(subcommand)]
        action: Option<ProjectsAction>,
    },
    /// Launch Codex and Claude Code side by side in Windows Terminal, or list/open saved workspaces
    #[command(args_conflicts_with_subcommands = true)]
    Workspace {
        #[command(subcommand)]
        action: Option<WorkspaceAction>,
        /// Directory for new sessions of both agents
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long)]
        codex_dir: Option<PathBuf>,
        #[arg(long)]
        claude_dir: Option<PathBuf>,
        /// Resume this Codex session id instead of starting a new one
        #[arg(long)]
        codex_resume: Option<String>,
        /// Resume this Claude session id instead of starting a new one
        #[arg(long)]
        claude_resume: Option<String>,
        /// Print the Windows Terminal command line instead of launching
        #[arg(long)]
        dry_run: bool,
    },
    /// Resume a session by native or internal id
    Resume {
        id: String,
        /// Replacement working directory (required when the original is missing)
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Launch even if the session belongs to a different account than the active login, or is already running
        #[arg(long)]
        force: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Export one conversation's visible messages to a new local file (never overwrites, never uploads)
    Export {
        id: String,
        /// txt, md or json
        #[arg(long, default_value = "md")]
        format: String,
        /// Destination file; it must not exist yet
        #[arg(long)]
        out: PathBuf,
    },
    /// Start a new session
    New {
        agent: String,
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Rebuild/update the session index
    Refresh,
    /// Delete indexed message text (sessions, aliases and favorites are kept)
    ClearContent,
    /// Diagnose installation, configuration and index
    Doctor,
    /// List or restore conversations deleted with a recoverable copy (the quarantine in AgentTerm's trash)
    Quarantine {
        #[command(subcommand)]
        action: QuarantineCmd,
    },
    /// List, approve or revoke declarative custom CLI integrations (`<config dir>/integrations/*.toml`)
    Integrations {
        #[command(subcommand)]
        action: IntegrationsCmd,
    },
    /// Terminal-restore verification (ok | error | panic | render-panic)
    #[command(name = "__selftest", hide = true)]
    SelfTest { mode: String },
    #[command(name = "__run", hide = true)]
    Run {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        dir: PathBuf,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        profile: Option<String>,
        #[arg(long = "launch-id")]
        launch_id: Option<String>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Some(n) = &cli.host_window {
        launch::set_host_name(n);
    }
    match run(cli) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("agentterm: {e}");
            ExitCode::from(2)
        }
    }
}

fn parse_agent(s: &str) -> Result<AgentId> {
    AgentId::parse(s).ok_or_else(|| Error::Invalid(format!("invalid agent id '{s}' (built-in agents: codex, claude)")))
}

fn print_sessions(rows: &[Session]) {
    for s in rows {
        println!(
            "{:<6} {}  {}  {:<20} {}",
            s.agent.as_str(),
            format_utc(s.updated_at),
            s.native_id,
            agentterm::sanitize::one_line(s.project_name.as_deref().unwrap_or("-"), 20),
            agentterm::sanitize::one_line(s.display_title(), 80)
        );
    }
    if rows.is_empty() {
        println!("(no sessions; run `agentterm refresh` first)");
    }
}

fn sync_index(store: &mut Store, adapters: &[Box<dyn AgentAdapter>], cfg: &Config) -> Result<()> {
    let n = store.counts().map(|(a, b)| a + b).unwrap_or(0);
    if n == 0 {
        agentterm::indexer::refresh(store, adapters, cfg)?;
    }
    Ok(())
}

fn describe(adapters: &[Box<dyn AgentAdapter>], call: &AgentCall) -> Result<String> {
    let spec = launch::resolve_call(adapters, call)?;
    Ok(format!(
        "{} {:?} (cwd {})",
        spec.program.display(),
        spec.args,
        spec.cwd.as_ref().map(|d| d.display().to_string()).unwrap_or_default()
    ))
}

fn quarantine_cmd(paths: &AppPaths, cfg: &Config, action: QuarantineCmd) -> Result<u8> {
    use agentterm::quarantine;
    let trash = paths.data_dir.join("trash");
    let adapters = build_adapters(cfg);
    let records = quarantine::list(&trash);
    let state = |r: &quarantine::Record| quarantine::validate(r, &trash, &adapters);
    match action {
        QuarantineCmd::List => {
            if records.is_empty() {
                println!("The quarantine is empty.");
            }
            for r in &records {
                let status = match state(r) {
                    Ok(_) => "restorable".to_string(),
                    Err(b) => format!("blocked: {}", b.describe()),
                };
                println!("batch {} | {} | {} bytes | {} -> {} | {status}", r.batch, r.agent, r.size, r.internal_id, r.original.display());
            }
            Ok(0)
        }
        QuarantineCmd::Restore { batch, id, yes } => {
            let chosen: Vec<_> = records.iter().filter(|r| r.batch == batch && id.as_deref().is_none_or(|i| i == r.internal_id)).collect();
            if chosen.is_empty() {
                return Err(Error::Invalid(format!("no recoverable conversation in batch '{batch}'")));
            }
            let mut store = agentterm::storage::Store::open(paths)?;
            let mut restored = Vec::new();
            for r in chosen {
                match state(r) {
                    Err(b) => println!("skip    {} ({})", r.original.display(), b.describe()),
                    Ok(size) if !yes => println!("would restore {} ({size} bytes)", r.original.display()),
                    Ok(size) => match quarantine::restore(r, &trash, &adapters, size) {
                        Ok(()) => {
                            println!("restored {}", r.original.display());
                            restored.push(r.original.clone());
                        }
                        Err(b) => println!("FAILED  {} ({})", r.original.display(), b.describe()),
                    },
                }
            }
            if !yes {
                println!("Preview only. Re-run with --yes to restore; existing files are never overwritten.");
            } else if !restored.is_empty() {
                agentterm::indexer::refresh_paths(&mut store, &adapters, cfg, &restored)?;
            }
            Ok(0)
        }
    }
}

fn integrations_cmd(cfg: &Config, action: IntegrationsCmd) -> Result<u8> {
    use agentterm::manifest::{self, Status};
    let dir = cfg.integrations_dir.clone().ok_or_else(|| Error::Invalid("no integrations directory".into()))?;
    match action {
        IntegrationsCmd::List => {
            println!("Manifests in {}", dir.display());
            let entries = manifest::load_dir(&dir);
            if entries.is_empty() {
                println!("  (none) - add <id>.toml files there; see docs/INTEGRATIONS.md");
            }
            for e in entries {
                let name = e.file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                match (&e.manifest, &e.status) {
                    (Some(m), st) => {
                        let status = match st {
                            Status::Approved => "approved".to_string(),
                            Status::NeedsApproval(why) => format!("needs approval ({why})"),
                            Status::Invalid(why) => format!("invalid ({why})"),
                        };
                        let caps = format!(
                            "launch{}{}",
                            if m.resume.is_some() { ", resume" } else { "" },
                            if m.history.is_some() { ", history" } else { "" }
                        );
                        println!("  {} ({}) [{caps}] {status}", m.id, name);
                    }
                    (None, Status::Invalid(why)) => println!("  {name}: invalid ({why})"),
                    (None, _) => {}
                }
            }
            Ok(0)
        }
        IntegrationsCmd::Approve { id, yes } => {
            let entry = manifest::load_dir(&dir)
                .into_iter()
                .find(|e| e.manifest.as_ref().is_some_and(|m| m.id == id))
                .ok_or_else(|| Error::Invalid(format!("no valid manifest with id '{id}' in {}", dir.display())))?;
            let m = entry.manifest.expect("filtered above");
            let exe = m.resolve_executable().ok_or_else(|| Error::Invalid(format!("executable '{}' was not found", m.executable)))?;
            println!("Integration {} ({})", m.id, m.display_name);
            println!("  will run     : {}", exe.display());
            println!("  new session  : {:?}", m.new_session.args);
            println!("  resume       : {}", m.resume.as_ref().map(|r| format!("{:?}", r.args)).unwrap_or_else(|| "not supported".into()));
            println!(
                "  history      : {}",
                m.history
                    .as_ref()
                    .map(|h| format!("read-only JSONL under {} root(s)", h.roots.len()))
                    .unwrap_or_else(|| "not supported".into())
            );
            println!("  deletion     : never (manifests cannot delete files)");
            if yes {
                manifest::approve(&dir, &id)?;
                println!("Approved. Restart AgentTerm or refresh agents to use it.");
            } else {
                println!("Not approved. Re-run with --yes to approve exactly this manifest and executable.");
            }
            Ok(0)
        }
        IntegrationsCmd::Revoke { id } => {
            println!("{}", if manifest::revoke(&dir, &id)? { "Approval withdrawn." } else { "There was no approval for that id." });
            Ok(0)
        }
    }
}

fn run(cli: Cli) -> Result<u8> {
    let paths = AppPaths::resolve();
    let cfg_result = Config::load(&paths.config_file);
    if let Some(Cmd::Doctor) = cli.cmd {
        let adapters = build_adapters(cfg_result.as_ref().map(Clone::clone).as_ref().unwrap_or(&Config::default()));
        print!("{}", agentterm::doctor::report(&paths, &cfg_result, &adapters));
        return Ok(0);
    }
    let mut cfg = cfg_result?;
    if let Some(t) = &cli.theme {
        if agentterm::tui::theme::ThemeId::parse(t).is_none() {
            let names: Vec<&str> = agentterm::tui::theme::ThemeId::ALL.iter().map(|t| t.slug()).collect();
            return Err(Error::Invalid(format!(
                "unknown theme '{}' (expected one of: {})",
                agentterm::sanitize::one_line(t, 40),
                names.join(", ")
            )));
        }
        cfg.ui.theme = t.clone();
    }
    if cli.no_color {
        cfg.ui.color_mode = "none".into();
    }
    let adapters = build_adapters(&cfg);
    let open_tui = |view: View| agentterm::tui::run(paths.clone(), cfg.clone(), build_adapters(&cfg), view).map(|_| 0u8);

    match cli.cmd {
        None => open_tui(if cfg.ui.startup_view == "dashboard" { View::Dashboard } else { View::Dual }),
        Some(c @ (Cmd::History { .. } | Cmd::Codex { .. } | Cmd::Claude { .. })) => {
            let (agent, view, plain, limit) = match c {
                Cmd::Codex { plain, limit } => (Some(AgentId::CODEX), View::Codex, plain, limit),
                Cmd::Claude { plain, limit } => (Some(AgentId::CLAUDE), View::Claude, plain, limit),
                Cmd::History { plain, limit } => (None, View::Unified, plain, limit),
                _ => unreachable!(),
            };
            if !plain {
                return open_tui(view);
            }
            let mut store = Store::open(&paths)?;
            sync_index(&mut store, &adapters, &cfg)?;
            print_sessions(&store.query(&Filter { agent, limit, ..Default::default() })?);
            Ok(0)
        }
        Some(Cmd::Search { query, agent, limit }) => {
            let agent = agent.as_deref().map(parse_agent).transpose()?;
            let mut store = Store::open(&paths)?;
            sync_index(&mut store, &adapters, &cfg)?;
            print_sessions(&store.query(&Filter { agent, text: query, limit, ..Default::default() })?);
            Ok(0)
        }
        Some(Cmd::Refresh) => {
            let start = std::time::Instant::now();
            let mut store = Store::open(&paths)?;
            let s = agentterm::indexer::refresh(&mut store, &adapters, &cfg)?;
            println!(
                "Scanned {} file(s): {} indexed, {} unchanged, {} removed, {} auxiliary skipped, {} error(s) in {:.2?}.",
                s.scanned,
                s.indexed,
                s.unchanged,
                s.removed,
                s.skipped_auxiliary,
                s.errors.len(),
                start.elapsed()
            );
            for e in s.errors.iter().take(10) {
                eprintln!("  warning: {e}");
            }
            Ok(0)
        }
        Some(Cmd::ClearContent) => {
            Store::open(&paths)?.clear_content()?;
            println!("Indexed message text deleted. Sessions, aliases and favorites are kept.");
            Ok(0)
        }
        Some(Cmd::Resume { id, cwd, force, dry_run }) => {
            let store = Store::open(&paths)?;
            let call = resume_call(&store, &adapters, &id, cwd, force)?;
            if dry_run {
                println!("{}", describe(&adapters, &call)?);
            } else {
                launch::resolve_call(&adapters, &call)?;
                ensure_not_running(&paths, &call, force)?;
                launch::launch_calls(&[call], &paths, None)?;
                println!("Launched in a new terminal tab (status: Starting; the Active view confirms Running).");
            }
            Ok(0)
        }
        Some(Cmd::Export { id, format, out }) => {
            let format = agentterm::export::Format::parse(&format)?;
            let store = Store::open(&paths)?;
            let s = store.find(&id)?.ok_or_else(|| Error::Invalid(format!("no indexed session matches '{id}'")))?;
            eprintln!("Warning: {}", agentterm::export::CONFIDENTIALITY_WARNING);
            let st = agentterm::export::export_session(&adapters, &s, format, &out, cfg.metadata_only)?;
            println!("Exported {} messages ({} bytes) to {}", st.messages, st.bytes, out.display());
            Ok(0)
        }
        Some(Cmd::New { agent, dir, dry_run }) => {
            let call = AgentCall {
                launch_id: None,
                agent: parse_agent(&agent)?,
                dir: dir.unwrap_or(std::env::current_dir().unwrap_or_default()),
                session: None,
                profile: None,
            };
            if dry_run {
                println!("{}", describe(&adapters, &call)?);
            } else {
                launch::resolve_call(&adapters, &call)?;
                launch::launch_calls(&[call], &paths, None)?;
                println!("Launched in a new terminal tab.");
            }
            Ok(0)
        }
        Some(Cmd::Dashboard) => open_tui(View::Dashboard),
        Some(Cmd::Last { agent, dry_run }) => {
            let agent = parse_agent(&agent)?;
            let mut store = Store::open(&paths)?;
            sync_index(&mut store, &adapters, &cfg)?;
            match agentterm::quick::last_session(&store, &adapters, agent)? {
                agentterm::quick::LastSession::None => Err(Error::Invalid(format!("no indexed {} session yet", agent.label()))),
                agentterm::quick::LastSession::Blocked { session, reason } => Err(Error::Invalid(format!(
                    "the most recent {} session ({}) is not resumed automatically: {reason}. No other session was chosen",
                    agent.label(),
                    agentterm::sanitize::one_line(session.display_title(), 40)
                ))),
                agentterm::quick::LastSession::Ready(s) => {
                    let call = resume_call(&store, &adapters, &s.native_id, None, false)?;
                    if dry_run {
                        println!("{}", describe(&adapters, &call)?);
                    } else {
                        launch::resolve_call(&adapters, &call)?;
                        ensure_not_running(&paths, &call, false)?;
                        let opts = launch::LaunchOptions::from_config(&cfg.terminal, agentterm::workspaces::Layout::Side);
                        let report = launch::launch_with_options(&[call], &paths, None, &opts)?;
                        println!("{}", report.summary());
                        if report.launched.is_empty() {
                            return Ok(1);
                        }
                    }
                    Ok(0)
                }
            }
        }
        Some(Cmd::DeleteHistory { ids, project, agent, profile, all_of, permanent, yes, agents_closed, confirm }) => {
            use agentterm::deletion::{Mode, Scope};
            let chosen = usize::from(!ids.is_empty())
                + usize::from(project.is_some())
                + usize::from(agent.is_some())
                + usize::from(!all_of.is_empty());
            if chosen != 1 {
                return Err(Error::Invalid("choose exactly one scope: --id, --project, --agent or --all-of".into()));
            }
            let scope = if !ids.is_empty() {
                Scope::Sessions(ids)
            } else if let Some(p) = project {
                Scope::Project(p)
            } else if let Some(a) = agent {
                Scope::Agent { agent: parse_agent(&a)?, profile }
            } else {
                Scope::AllOf(all_of.iter().map(|a| parse_agent(a)).collect::<Result<_>>()?)
            };
            let mode = if permanent { Mode::Permanent } else { Mode::Quarantine };
            let mut store = Store::open(&paths)?;
            // Plan against what is on disk now (incremental, unchanged files are not re-read).
            agentterm::indexer::refresh(&mut store, &adapters, &cfg)?;
            let reg = agentterm::registry::Registry::open(&paths).ok();
            let probe = agentterm::registry::SystemProbe;
            let now = agentterm::registry::now_secs();
            let lister = agentterm::procscan::SystemLister;
            let guards = agentterm::deletion::Guards { registry: reg.as_ref(), probe: &probe, lister: &lister, agents_closed };
            let plan = agentterm::deletion::build_plan(&store, &adapters, &guards, scope, mode, now)?;
            println!("Scope: {}", plan.scope.label());
            println!(
                "Mode: {}",
                if plan.recoverable() {
                    "quarantine (recoverable from AgentTerm's trash folder)"
                } else {
                    "PERMANENT (not recoverable, not securely erased)"
                }
            );
            for (a, p, n) in plan.groups() {
                println!("  {a} / profile {p}: {n} conversation(s)");
            }
            for w in plan.activity_warnings() {
                println!("Warning: {w}");
            }
            for i in plan.blocked() {
                println!("  skipped {}: {}", i.session.internal_id, i.block.as_ref().map(|b| b.describe()).unwrap_or_default());
            }
            println!("Only local conversation files are removed; remote or cloud copies are not affected.");
            if plan.deletable_count() == 0 {
                println!("Nothing to delete.");
                return Ok(0);
            }
            if !yes {
                println!(
                    "Preview only. Re-run with --yes{} to delete.",
                    if plan.requires_typed_confirmation() {
                        format!(" --confirm \"{}\"", plan.confirmation_phrase())
                    } else {
                        String::new()
                    }
                );
                return Ok(0);
            }
            if plan.requires_typed_confirmation() && confirm.as_deref() != Some(plan.confirmation_phrase().as_str()) {
                return Err(Error::Invalid(format!("bulk deletion needs --confirm \"{}\"", plan.confirmation_phrase())));
            }
            let out = agentterm::deletion::execute(&plan, &mut store, &adapters, &guards, &paths, now);
            println!("{}", out.summary());
            for (id, why) in out.failed.iter().chain(out.skipped.iter()) {
                println!("  {id}: {why}");
            }
            Ok(if out.failed.is_empty() { 0 } else { 1 })
        }
        Some(Cmd::Projects { action }) => {
            let mut meta = agentterm::projects::ProjectStore::load(&agentterm::projects::ProjectStore::path_for(&paths));
            match action {
                Some(ProjectsAction::Favorite { dir, off }) => {
                    meta.set_favorite(&dir, !off)?;
                    println!("{} {}", if off { "Favorite cleared:" } else { "Favorite set:" }, dir.display());
                }
                Some(ProjectsAction::Alias { dir, text }) => {
                    meta.set_alias(&dir, &text)?;
                    println!("Alias updated for {}", dir.display());
                }
                None => {
                    let mut store = Store::open(&paths)?;
                    sync_index(&mut store, &adapters, &cfg)?;
                    for p in meta.merge(store.projects()?).into_iter().take(cfg.projects.recent_limit.max(20)) {
                        println!(
                            "{} {:>4} sessions  {}  {}{}",
                            if p.favorite { "*" } else { " " },
                            p.sessions,
                            agentterm::sanitize::one_line(p.display_name(), 30),
                            agentterm::sanitize::one_line(&p.directory.to_string_lossy(), 80),
                            if p.exists { "" } else { "  (missing)" }
                        );
                    }
                }
            }
            Ok(0)
        }
        Some(Cmd::Workspace { action: Some(action), .. }) => {
            let ws_store = agentterm::workspaces::WorkspaceStore::load(&agentterm::workspaces::WorkspaceStore::path_for(&paths));
            match action {
                WorkspaceAction::List => {
                    for w in &ws_store.items {
                        let entries: Vec<String> = w
                            .entries
                            .iter()
                            .map(|e| format!("{}: {}", e.agent, if e.session.is_some() { "resume" } else { "new" }))
                            .collect();
                        println!(
                            "{}  {}  [{}; {}]",
                            w.id,
                            agentterm::sanitize::one_line(&w.name, 40),
                            if entries.is_empty() { "no entries".to_string() } else { entries.join(", ") },
                            w.layout.label()
                        );
                    }
                    if ws_store.items.is_empty() {
                        println!("(no saved workspaces)");
                    }
                    Ok(0)
                }
                WorkspaceAction::Open { workspace, dry_run } => {
                    let ws = agentterm::quick::find_workspace(&ws_store, &workspace)?;
                    let store = Store::open(&paths)?;
                    let profiles: Vec<agentterm::domain::Profile> = adapters.iter().flat_map(|a| a.discover_profiles()).collect();
                    let calls = agentterm::quick::workspace_calls(ws, &store, &adapters, &profiles)?;
                    for c in &calls {
                        launch::resolve_call(&adapters, c)?;
                        ensure_not_running(&paths, c, false)?;
                    }
                    let opts = launch::LaunchOptions::from_config(&cfg.terminal, ws.layout);
                    if dry_run {
                        let me = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("agentterm"));
                        for launch::PlanStep { args, .. } in
                            launch::wt_plan(&me, &calls, &opts, &launch::detect_host(), "agentterm-preview")
                        {
                            println!("wt {}", args.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" "));
                        }
                        return Ok(0);
                    }
                    let report = launch::launch_with_options(&calls, &paths, Some(&ws.name), &opts)?;
                    println!("{}", report.summary());
                    Ok(if report.launched.is_empty() { 1 } else { 0 })
                }
            }
        }
        Some(Cmd::Workspace { dir, codex_dir, claude_dir, codex_resume, claude_resume, dry_run, .. }) => {
            let store = Store::open(&paths)?;
            let default_dir = dir.unwrap_or(std::env::current_dir().unwrap_or_default());
            let mut calls = Vec::new();
            for (agent, resume, d) in [(AgentId::CODEX, codex_resume, codex_dir), (AgentId::CLAUDE, claude_resume, claude_dir)] {
                calls.push(match resume {
                    Some(id) => {
                        let c = resume_call(&store, &adapters, &id, d, false)?;
                        if c.agent != agent {
                            return Err(Error::Invalid(format!("session '{id}' is not a {} session", agent.label())));
                        }
                        c
                    }
                    None => {
                        AgentCall { launch_id: None, agent, dir: d.unwrap_or_else(|| default_dir.clone()), session: None, profile: None }
                    }
                });
            }
            for c in &calls {
                launch::resolve_call(&adapters, c)?;
            }
            for w in launch::workspace_warnings(&calls) {
                eprintln!("warning: {w}");
            }
            if dry_run {
                let me = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("agentterm"));
                for launch::PlanStep { args: a, .. } in launch::wt_plan(
                    &me,
                    &calls,
                    &launch::LaunchOptions::from_config(&cfg.terminal, Default::default()),
                    &launch::detect_host(),
                    "agentterm-preview",
                ) {
                    println!("wt {}", a.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" "));
                }
            } else {
                match launch::launch_calls(&calls, &paths, None)? {
                    launch::Launched::WindowsTerminal => println!("Workspace opened in Windows Terminal (Codex left, Claude right)."),
                    launch::Launched::SeparateWindows => println!("Windows Terminal not found; opened two separate console windows."),
                }
            }
            Ok(0)
        }
        Some(Cmd::SelfTest { mode }) => {
            agentterm::tui::selftest(&mode)?;
            Ok(0)
        }
        Some(Cmd::Run { agent, dir, session, profile, launch_id }) => {
            let call = AgentCall { launch_id: launch_id.clone(), agent: parse_agent(&agent)?, dir, session, profile };
            match launch::resolve_call(&adapters, &call).and_then(|spec| launch::run_tracked(&spec, launch_id.as_deref(), &paths)) {
                Ok(code) => Ok(code.clamp(0, 255) as u8),
                Err(e) => {
                    // Keep the pane open so the failure is readable.
                    eprintln!("agentterm: {e}\n\nPress Enter to close.");
                    let mut s = String::new();
                    let _ = std::io::stdin().read_line(&mut s);
                    Ok(1)
                }
            }
        }
        Some(Cmd::Doctor) => unreachable!("handled above"),
        Some(Cmd::Integrations { action }) => integrations_cmd(&cfg, action),
        Some(Cmd::Quarantine { action }) => quarantine_cmd(&paths, &cfg, action),
    }
}
