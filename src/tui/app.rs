//! Application state and input handling. Rendering lives in `ui`.
use super::layout::LayoutMode;
use super::menu::Menu;
use super::theme::{self, Theme, ThemeId};
use crate::agents::{AgentAdapter, adapter_for};
use crate::config::Config;
use crate::domain::{AgentId, Message, Profile, ResumeIssue, Session};
use crate::indexer::RefreshStats;
use crate::launch::{self, AgentCall, EntryState};
use crate::launcher::{Job, JobEvent};
use crate::platform::AppPaths;
use crate::registry::{Launch, ProcessProbe, SystemProbe};
use crate::storage::{Filter, ProjectRow, Store};
use crate::sync::{SyncHandle, SyncState};
use crate::workspaces::{Entry, Layout, Workspace, WorkspaceStore};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::Instant;

#[path = "app_agents.rs"]
mod agents_view;
#[path = "app_browse.rs"]
mod browse;
#[path = "app_clean.rs"]
mod clean;
#[path = "app_dash.rs"]
mod dash;
#[path = "app_extra.rs"]
mod extra;
#[path = "app_palette.rs"]
mod palette;
#[path = "app_quar.rs"]
mod quar;
pub use browse::{BrowseMode, BrowseTarget, Browser};
pub use clean::{CleanRow, CleanTarget, CleanView, CleanupDlg};
pub use dash::DashItem;
pub use palette::{ExportDialog, PaletteAction, palette_items};
pub use quar::{QuarDlg, QuarOp, QuarRow};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Dual,
    Codex,
    Claude,
    Unified,
    Projects,
    Favorites,
    /// Sessions launched through AgentTerm, verified against the operating system.
    Active,
    /// Saved two-slot workspaces.
    Workspaces,
    /// Quick actions, recent sessions, favorites, projects and workspaces.
    Dashboard,
    /// Recognized AI CLI tools: discovery status, enablement and adapter availability.
    Agents,
}

pub const VIEWS: [View; 10] = [
    View::Dual,
    View::Codex,
    View::Claude,
    View::Unified,
    View::Projects,
    View::Favorites,
    View::Active,
    View::Workspaces,
    View::Dashboard,
    View::Agents,
];

impl View {
    pub fn label(self) -> &'static str {
        match self {
            View::Dual => "Dual",
            View::Codex => "Codex",
            View::Claude => "Claude",
            View::Unified => "Unified",
            View::Projects => "Projects",
            View::Favorites => "Favorites",
            View::Active => "Active",
            View::Workspaces => "Workspaces",
            View::Dashboard => "Dashboard",
            View::Agents => "Agents",
        }
    }

    /// Views that list launches or workspaces instead of indexed sessions.
    pub fn is_aux(self) -> bool {
        matches!(self, View::Active | View::Workspaces | View::Dashboard | View::Agents)
    }
}

pub enum Msg {
    Refreshed(std::result::Result<RefreshStats, String>),
    Sync(SyncState),
    /// A directory listing requested by the directory browser (request number, result).
    Dir(u64, crate::dirbrowser::Listing),
    /// Finished agent discovery: reports and the refreshed version cache.
    Agents(Vec<crate::discovery::AgentReport>, crate::discovery::VersionCache),
    /// Progress or completion of launch job number `n` (events of an older job are ignored).
    Launch(u64, JobEvent),
    /// Progress or result of history-cleanup job number `n` (events of an older job are ignored).
    Clean(u64, crate::cleanup::Event),
    /// Finished restore of quarantined conversations (one result per requested record).
    Restored(Vec<(std::result::Result<(), crate::quarantine::Block>, crate::quarantine::Record)>),
}

/// What to do when a launch finishes. Set by whoever starts it; never read by the worker.
#[derive(Clone, Debug, Default)]
pub struct PostLaunch {
    /// Shown when every entry started (otherwise the launch report is shown).
    pub success: String,
    /// Clear the transient selection once at least one entry started.
    pub clear_staged: bool,
    /// Appended to a fully successful launch.
    pub warning: Option<String>,
}

/// The launch in progress: at most one at a time, so a second request is refused instead of racing it.
pub struct LaunchView {
    pub id: u64,
    pub job: Job,
    /// One short agent tag and state per requested entry, in request order.
    pub tags: Vec<String>,
    pub states: Vec<EntryState>,
    pub post: PostLaunch,
    /// Set when the worker thread was seen finished without its final message (it died); acted on after a grace period.
    pub finished_seen: Option<Instant>,
}

impl LaunchView {
    pub fn started(&self) -> usize {
        self.states.iter().filter(|s| s.started()).count()
    }
    pub fn registered(&self) -> usize {
        self.states.iter().filter(|s| **s == EntryState::Registered).count()
    }
}

/// How the staged selection opens. Pane counts above `launch::VERIFIED_PANES` are never offered as splits.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PairMode {
    /// Panes of one new tab in columns (two: left/right; three: columns; four: 2x2 grid).
    #[default]
    Side,
    /// Panes of one new tab in rows (two: top/bottom; three: rows; four: 2x2 grid).
    Stacked,
    /// One tab per session.
    Tabs,
    /// A separate Windows Terminal window (split panes).
    Window,
}

impl PairMode {
    pub const ALL: [PairMode; 4] = [PairMode::Side, PairMode::Stacked, PairMode::Tabs, PairMode::Window];

    pub fn label(self) -> &'static str {
        match self {
            PairMode::Side => "Side",
            PairMode::Stacked => "Stacked",
            PairMode::Tabs => "Tabs",
            PairMode::Window => "Window",
        }
    }

    /// Compact ASCII picture of the arrangement for `n` sessions (letters are pane order).
    pub fn glyph(self, n: usize) -> String {
        let n = n.clamp(2, 4);
        let letters: Vec<char> = ('A'..='D').take(n).collect();
        let join = |sep: &str| letters.iter().map(char::to_string).collect::<Vec<_>>().join(sep);
        match (self, n) {
            (PairMode::Tabs, _) => letters.iter().map(|l| format!("[{l}]")).collect(),
            (PairMode::Window, _) => format!("[{}]+", if n == 4 { "AB/CD".to_string() } else { join("|") }),
            (_, 4) => "[AB/CD]".into(),
            (PairMode::Side, _) => format!("[{}]", join("|")),
            (PairMode::Stacked, _) => format!("[{}]", join("/")),
        }
    }

    pub fn layout(self) -> Layout {
        if self == PairMode::Stacked { Layout::Stacked } else { Layout::Side }
    }

    /// True when this arrangement can open `n` sessions (splits are limited to the verified pane count).
    pub fn available(self, n: usize) -> bool {
        self == PairMode::Tabs || n <= launch::VERIFIED_PANES
    }

    /// The next arrangement that can open `n` sessions.
    pub fn next(self, n: usize) -> PairMode {
        self.next_where(|m| m.available(n))
    }

    /// The next arrangement accepted by `ok` (the app also excludes unsafe host-window splits).
    pub fn next_where(self, ok: impl Fn(PairMode) -> bool) -> PairMode {
        let i = PairMode::ALL.iter().position(|m| *m == self).unwrap_or(0);
        (1..=PairMode::ALL.len()).map(|d| PairMode::ALL[(i + d) % PairMode::ALL.len()]).find(|m| ok(*m)).unwrap_or(PairMode::Tabs)
    }
}

/// One entry of the transient workspace selection: what will launch, plus why it cannot (when it cannot).
#[derive(Clone, Debug)]
pub struct Staged {
    pub entry: Entry,
    /// The indexed session behind a resume entry (`None` for a new-session entry).
    pub session: Option<Session>,
    /// Reason the entry cannot launch right now (session gone, agent disabled, ...). Never dropped silently.
    pub problem: Option<String>,
}

impl Staged {
    pub fn agent(&self) -> AgentId {
        self.entry.agent
    }
    pub fn project(&self) -> String {
        let d = PathBuf::from(&self.entry.dir);
        d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.entry.dir.clone())
    }
    pub fn title(&self) -> String {
        match &self.session {
            Some(s) => s.display_title().to_string(),
            None if self.entry.session.is_some() => {
                format!("session {}", crate::sanitize::one_line(self.entry.session.as_deref().unwrap_or(""), 12))
            }
            None => "New session".to_string(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    /// Add the selected session to the split workspace.
    Stage,
    /// Remove the n-th staged entry.
    Unstage(usize),
    /// Move the n-th staged entry earlier (true) or later (false).
    StageMove(usize, bool),
    LaunchPair,
    ClearPair,
    /// Stop a running launch before its next terminal command (started tabs and panes stay).
    CancelLaunch,
    SetMode(PairMode),
    /// Open the workspace selection dialog.
    StagedList,
    /// Add a new-session entry to the selection.
    StageNew,
    /// Save the selection as a named workspace.
    StageSave,
    DismissTip,
    Settings,
    Resume,
    Preview,
    OpenFolder,
    Favorite,
    NewSession,
    Workspace,
    Refresh,
    AgentsRefresh,
    AgentToggle,
    AgentDetails,
    AgentPath,
    AgentHistory,
    AgentNew,
    Help,
    Details,
    Theme,
    Alias,
    CopyId,
    /// Delete the marked conversations, the selected one, or the focused project's history (always previewed first).
    Delete,
    /// Open the History Cleanup dialog for every agent.
    Cleanup,
    CleanAgent,
    CleanProject,
    SelectAll,
    ClearSelection,
    ToggleMark,
    ProjectView,
    WsLaunch,
    WsEdit,
    WsRename,
    WsDuplicate,
    WsDelete,
    ActiveDetails,
    ActiveVerify,
    ActiveForget,
    /// Toggle between all projects (default) and the launch directory.
    ToggleScope,
    /// Cycle all statuses / non-archived / archived.
    CycleArchive,
    /// Cycle sorting by updated / created time.
    CycleSort,
    /// Open the quarantine recovery dialog.
    Quarantine,
    QuarantineBatch,
    QuarantineAll,
    QuarantineRestore,
    QuarantineBack,
    QuarantineClose,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Tab(View),
    /// History chip of one registered agent (unified history filtered to it).
    AgentChip(AgentId),
    Row {
        pane: usize,
        index: usize,
    },
    /// Row of the Active / Workspaces list.
    Aux(usize),
    Project(usize),
    Action(Action),
    Search,
    /// Agent tab in the title of a single-list Dual view.
    PaneSwitch(usize),
    ThemeItem(usize),
    /// Row of the workspace session picker.
    Pick(usize),
    /// Click outside a dismissible dialog.
    Dismiss,
    /// Click inside a dialog that is not a control.
    Noop,
}

#[derive(Default)]
pub struct Pane {
    pub rows: Vec<Session>,
    pub sel: usize,
    pub offset: usize,
}

impl Pane {
    pub fn selected(&self) -> Option<&Session> {
        self.rows.get(self.sel)
    }
    pub fn move_by(&mut self, delta: isize) {
        if self.rows.is_empty() {
            self.sel = 0;
            return;
        }
        let max = self.rows.len() as isize - 1;
        self.sel = (self.sel as isize + delta).clamp(0, max) as usize;
    }
}

// Only one dialog exists at a time, so boxing the large variants would add nothing.
#[allow(clippy::large_enum_variant)]
pub enum Dialog {
    Help {
        scroll: usize,
    },
    Details,
    Theme {
        sel: usize,
        original: Theme,
    },
    /// `cache` holds the wrapped lines for the width they were built at.
    Preview {
        title: String,
        messages: Vec<Message>,
        scroll: usize,
        cache: Option<(usize, Vec<ratatui::text::Line<'static>>)>,
    },
    Alias {
        id: String,
        text: String,
    },
    NewSession {
        agent: AgentId,
        dir: String,
        /// Explicit profile id (None = the agent's default login).
        profile: Option<String>,
    },
    /// Delete conversations: preview of a validated plan, then confirmation (default is cancel).
    Delete {
        plan: Box<crate::deletion::Plan>,
        typed: String,
    },
    /// A resume target is already running (verified) from an earlier AgentTerm launch.
    ActiveWarn {
        calls: Vec<AgentCall>,
        workspace: Option<(String, Layout)>,
        lines: Vec<String>,
    },
    /// Profile choice for resuming `session` (or browsing profiles when there is none).
    Profiles {
        session: Option<Session>,
        sel: usize,
    },
    /// Editing the explicit executable path of an agent.
    AgentPath {
        agent: AgentId,
        text: String,
    },
    WsName {
        purpose: WsPurpose,
        text: String,
    },
    WsEdit {
        ws: Workspace,
        is_new: bool,
        row: usize,
        editing: bool,
    },
    /// Searchable session picker for one workspace slot; Esc returns to the editor.
    WsPick(Box<WsPick>),
    /// Read-only folder chooser (see `app_browse`).
    DirBrowser(Box<Browser>),
    /// Ctrl+P: typed actions only.
    Palette {
        query: String,
        sel: usize,
    },
    /// Local alias for a project directory (stored in projects.json, never in the project).
    ProjectAlias {
        dir: PathBuf,
        text: String,
    },
    Settings {
        sel: usize,
        edit: Option<String>,
        note: String,
    },
    Export(Box<ExportDialog>),
    Confirm {
        text: String,
        action: ConfirmAction,
    },
    /// Options of a history cleanup (agents, favorites, complete mode, recoverable copy).
    Cleanup(Box<CleanupDlg>),
    /// Recover quarantined conversations (list, mark, confirm, restore).
    Quarantine(Box<QuarDlg>),
    /// A cleanup step is running on the worker; Esc cancels it.
    Working {
        text: String,
    },
    /// Read-only text (Esc closes).
    Info {
        title: String,
        text: String,
    },
    Resolve {
        session: Session,
        issue: ResumeIssue,
        dir: String,
    },
    /// The transient workspace selection (`App.staged`): review, reorder, remove, launch.
    Staging,
}

/// State of the workspace slot session picker (a nested dialog over the workspace editor).
#[derive(Clone, Debug)]
pub struct WsPick {
    pub ws: Workspace,
    pub is_new: bool,
    pub row: usize,
    pub agent: AgentId,
    pub query: String,
    /// Restrict to the slot's directory.
    pub project_only: bool,
    pub rows: Vec<Session>,
    /// Per row: why the session cannot be resumed (None = resumable).
    pub issues: Vec<Option<String>>,
    pub sel: usize,
    /// Tail of the selected session's conversation (loaded when the selection changes).
    pub preview: Vec<crate::domain::Message>,
}

#[derive(Clone, Debug)]
pub enum WsPurpose {
    /// Save a freshly built workspace under the typed name.
    SaveNew(Box<Workspace>),
    Rename(String),
    Duplicate(String),
}

#[derive(Clone, Debug)]
pub enum ConfirmAction {
    /// Removes the saved workspace record only.
    DeleteWorkspace(String),
    /// Removes a finished launch record from AgentTerm's registry only.
    ForgetLaunch(String),
}

pub struct App {
    pub store: Store,
    pub paths: AppPaths,
    pub cfg: Config,
    pub adapters: Vec<Box<dyn AgentAdapter>>,
    pub profiles: Vec<Profile>,
    tx: Sender<Msg>,
    pub view: View,
    pub focus: usize,
    pub search: String,
    pub searching: bool,
    pub panes: Vec<Pane>,
    pub projects: Vec<ProjectRow>,
    pub project_sel: usize,
    pub project_offset: usize,
    pub dialog: Option<Dialog>,
    pub status: String,
    pub status_is_error: bool,
    pub refreshing: bool,
    /// Unified history restricted to one agent (set by the agent chips and the Agents view).
    pub agent_filter: Option<AgentId>,
    /// History scope: `true` shows only the launch directory's conversations; the default is global (all projects).
    pub scope_cwd: bool,
    pub archive: crate::storage::ArchiveScope,
    pub sort: crate::storage::SortKey,
    /// Rows requested per list; grows by `PAGE` as the selection nears the end (lazy loading, bounded per step).
    page_limit: usize,
    pub agents: Vec<crate::discovery::AgentReport>,
    pub agent_counts: std::collections::HashMap<AgentId, usize>,
    pub discovering: bool,
    /// Where discovery looks for executables (`None` = the process environment). Tests point it at stand-ins.
    pub discovery_env: Option<crate::discovery::SearchEnv>,
    pub discovery_started: bool,
    pub discovery_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub discovery_cache: crate::discovery::VersionCache,
    pub sync_state: SyncState,
    pub sync: Option<SyncHandle>,
    pub active: Vec<Launch>,
    pub aux_sel: usize,
    pub aux_offset: usize,
    pub dash_items: Vec<DashItem>,
    pub project_meta: crate::projects::ProjectStore,
    pub workspaces: WorkspaceStore,
    pub probe: Box<dyn ProcessProbe>,
    last_verify: Instant,
    pub counts: (usize, usize),
    pub truncated: bool,
    pub quit: bool,
    pub hits: Vec<(Rect, Hit)>,
    pub page: usize,
    pub dialog_page: usize,
    /// Transient workspace selection: staged with `+`, reviewed with `W`, launched with `L`, never saved implicitly.
    pub staged: Vec<Staged>,
    pub staged_sel: usize,
    /// Probe/test seam: when set, launches use this wrapper executable and terminal starter instead of the system's.
    pub spawn_override: Option<(PathBuf, Arc<dyn launch::Spawner + Send + Sync>)>,
    /// The launch in progress, if any (one at a time).
    pub launch: Option<LaunchView>,
    launch_seq: u64,
    /// Completion handling for the next launch started by `launch_guarded` (kept while a confirmation dialog is open).
    pub next_post: PostLaunch,
    /// Conversations marked with `m` for a bulk action (internal ids).
    pub marked: Vec<String>,
    /// Row (internal id) where Shift+click ranges start.
    pub anchor: Option<String>,
    /// Open context menu, if any (never together with a dialog).
    pub menu: Option<Menu>,
    /// The history-cleanup step in progress, if any (one at a time).
    pub clean: Option<CleanView>,
    clean_seq: u64,
    /// Terminal clipboard sequence waiting to be written by the event loop (Copy session ID).
    pub pending_osc: Option<String>,
    pub pair_mode: PairMode,
    /// First-use hint in the split-workspace strip; dismissed once, remembered in the data directory.
    pub tip_visible: bool,
    pub theme: Theme,
    pub layout_mode: LayoutMode,
    pub viewport: Rect,
    /// Pane rectangles of the last frame with the `focus` value each represents.
    pub pane_areas: Vec<(Rect, usize)>,
    pub cwd: PathBuf,
    pub(super) dirty: bool,
    last_click: Option<(Instant, Hit)>,
}

/// Rows loaded per list page; more are loaded on demand while navigating.
const PAGE: usize = 500;

impl App {
    pub fn new(store: Store, paths: AppPaths, cfg: Config, adapters: Vec<Box<dyn AgentAdapter>>, tx: Sender<Msg>, view: View) -> App {
        let profiles = adapters.iter().flat_map(|a| a.discover_profiles()).collect();
        let paths_for_ws = paths.clone();
        let (theme, warning) = theme::from_config(&cfg.ui, |k| std::env::var(k).ok());
        let mut app = App {
            store,
            paths,
            cfg,
            adapters,
            profiles,
            tx,
            view,
            focus: 0,
            search: String::new(),
            searching: false,
            panes: vec![Pane::default()],
            projects: Vec::new(),
            project_sel: 0,
            project_offset: 0,
            dialog: None,
            status: "Ready.".into(),
            status_is_error: false,
            refreshing: false,
            agent_filter: None,
            scope_cwd: false,
            archive: Default::default(),
            sort: Default::default(),
            page_limit: PAGE,
            agents: Vec::new(),
            agent_counts: Default::default(),
            discovering: false,
            discovery_env: None,
            discovery_started: false,
            discovery_cancel: Default::default(),
            discovery_cache: Default::default(),
            sync_state: SyncState::Off,
            sync: None,
            active: Vec::new(),
            aux_sel: 0,
            aux_offset: 0,
            dash_items: Vec::new(),
            project_meta: crate::projects::ProjectStore::load(&crate::projects::ProjectStore::path_for(&paths_for_ws)),
            workspaces: WorkspaceStore::load(&WorkspaceStore::path_for(&paths_for_ws)),
            probe: Box::new(SystemProbe),
            last_verify: Instant::now(),
            counts: (0, 0),
            truncated: false,
            quit: false,
            hits: Vec::new(),
            page: 10,
            dialog_page: 10,
            staged: Vec::new(),
            staged_sel: 0,
            spawn_override: None,
            launch: None,
            launch_seq: 0,
            next_post: PostLaunch::default(),
            marked: Vec::new(),
            anchor: None,
            menu: None,
            clean: None,
            clean_seq: 0,
            pending_osc: None,
            pair_mode: PairMode::Side,
            tip_visible: !paths_for_ws.data_dir.join("tip.dismissed").exists(),
            theme,
            layout_mode: LayoutMode::Standard,
            viewport: Rect::default(),
            pane_areas: Vec::new(),
            cwd: std::env::current_dir().unwrap_or_default(),
            dirty: false,
            last_click: None,
        };
        if let Some(w) = warning {
            app.error(w);
        }
        if let Some(w) = app.workspaces.warning.clone() {
            app.error(w);
        }
        app
    }

    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    pub fn info(&mut self, s: impl Into<String>) {
        self.status = crate::sanitize::one_line(&s.into(), 300);
        self.status_is_error = false;
    }

    pub fn error(&mut self, s: impl Into<String>) {
        self.status = crate::sanitize::one_line(&s.into(), 300);
        self.status_is_error = true;
    }

    // ---- data ----

    fn query(&self, f: Filter) -> Vec<Session> {
        let project = f.project.clone().or_else(|| self.scope_cwd.then(|| self.cwd.clone()));
        self.store
            .query(&Filter { limit: self.page_limit, text: self.search.clone(), archive: self.archive, sort: self.sort, project, ..f })
            .unwrap_or_default()
    }

    /// Loads the next page when the selection reaches the end of a full list.
    fn load_more_if_needed(&mut self) {
        let idx = if self.view == View::Projects { 0 } else { self.focus };
        let Some(p) = self.panes.get(idx) else { return };
        if p.rows.len() >= self.page_limit && p.sel + 25 >= p.rows.len() {
            self.page_limit += PAGE;
            self.reload();
        }
    }

    /// Rows requested per list (tests that inject rows declare the list fully loaded).
    #[doc(hidden)]
    pub fn set_page_limit(&mut self, n: usize) {
        self.page_limit = n.max(1);
    }

    /// Resets paging after a filter change so the new list starts small again.
    fn filters_changed(&mut self) {
        self.page_limit = PAGE;
        self.reload();
    }

    pub fn toggle_scope(&mut self) {
        self.scope_cwd = !self.scope_cwd;
        self.filters_changed();
        self.info(if self.scope_cwd { "Showing the current directory only" } else { "Showing all projects" });
    }

    pub fn cycle_archive(&mut self) {
        self.archive = self.archive.next();
        self.filters_changed();
        self.info(format!("Showing: {}", self.archive.label()));
    }

    pub fn cycle_sort(&mut self) {
        self.sort = self.sort.next();
        self.filters_changed();
        self.info(self.sort.label().to_string());
    }

    /// Short labels of the active non-default history filters (empty for the global default).
    pub fn scope_summary(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.scope_cwd {
            v.push("folder");
        }
        match self.archive {
            crate::storage::ArchiveScope::All => {}
            crate::storage::ArchiveScope::Live => v.push("non-archived"),
            crate::storage::ArchiveScope::Archived => v.push("archived"),
        }
        if self.sort == crate::storage::SortKey::Created {
            v.push("created");
        }
        v
    }

    pub fn pane_count(&self) -> usize {
        matches!(self.view, View::Dual | View::Projects).then_some(2).unwrap_or(1)
    }

    pub fn reload(&mut self) {
        self.prune_marks();
        let keep: Vec<Option<String>> = self.panes.iter().map(|p| p.selected().map(|s| s.internal_id.clone())).collect();
        let old_offsets: Vec<usize> = self.panes.iter().map(|p| p.offset).collect();
        let panes: Vec<Vec<Session>> = match self.view {
            View::Dual => vec![
                self.query(Filter { agent: Some(AgentId::CODEX), ..Default::default() }),
                self.query(Filter { agent: Some(AgentId::CLAUDE), ..Default::default() }),
            ],
            View::Codex => vec![self.query(Filter { agent: Some(AgentId::CODEX), ..Default::default() })],
            View::Claude => vec![self.query(Filter { agent: Some(AgentId::CLAUDE), ..Default::default() })],
            View::Unified => vec![self.query(Filter { agent: self.agent_filter, ..Default::default() })],
            View::Favorites => vec![self.query(Filter { favorites_only: true, ..Default::default() })],
            View::Active | View::Workspaces | View::Dashboard | View::Agents => {
                self.reload_aux();
                vec![Vec::new()]
            }
            View::Projects => {
                self.project_meta = crate::projects::ProjectStore::load(&crate::projects::ProjectStore::path_for(&self.paths));
                self.projects = self
                    .project_meta
                    .merge(self.store.projects().unwrap_or_default())
                    .into_iter()
                    .map(|p| ProjectRow {
                        name: format!("{}{}", if p.favorite { "* " } else { "" }, p.display_name()),
                        directory: p.directory,
                        sessions: p.sessions,
                        latest: p.latest,
                    })
                    .collect();
                self.project_sel = self.project_sel.min(self.projects.len().saturating_sub(1));
                let dir = self.projects.get(self.project_sel).map(|p| p.directory.clone());
                vec![dir.map(|d| self.query(Filter { project: Some(d), ..Default::default() })).unwrap_or_default()]
            }
        };
        self.truncated = panes.iter().any(|p| p.len() >= self.page_limit);
        self.panes = panes
            .into_iter()
            .enumerate()
            .map(|(i, rows)| {
                let sel = keep.get(i).and_then(|k| k.as_ref()).and_then(|id| rows.iter().position(|s| &s.internal_id == id)).unwrap_or(0);
                let offset = old_offsets.get(i).copied().filter(|_| keep.get(i).is_some_and(|k| k.is_some())).unwrap_or(0).min(sel);
                Pane { rows, sel, offset }
            })
            .collect();
        self.focus = self.focus.min(self.pane_count() - 1);
        self.counts = self.store.counts().unwrap_or((0, 0));
        self.validate_staged();
    }

    /// Starts the live watcher unless disabled in the configuration.
    pub fn start_sync(&mut self) {
        if !self.cfg.sync.live {
            self.sync_state = SyncState::Off;
            return;
        }
        let tx = self.tx.clone();
        self.sync_state = SyncState::Live;
        self.sync = Some(crate::sync::start(self.paths.clone(), self.cfg.clone(), move |s| {
            let _ = tx.send(Msg::Sync(s));
        }));
    }

    /// Pauses or resumes live sync (resuming triggers one catch-up refresh).
    pub fn toggle_sync_pause(&mut self) {
        let Some(h) = &self.sync else {
            self.info("Live sync is not running (disabled or unavailable).");
            return;
        };
        let pause = self.sync_state != SyncState::Paused;
        h.set_paused(pause);
        self.sync_state = if pause { SyncState::Paused } else { SyncState::Live };
        self.info(if pause { "Live sync paused. Press P to resume." } else { "Live sync resumed." });
    }

    pub fn start_refresh(&mut self) {
        if self.refreshing {
            return;
        }
        self.refreshing = true;
        self.info("Indexing sessions…");
        let (paths, cfg, tx) = (self.paths.clone(), self.cfg.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let result = (|| {
                let mut store = Store::open(&paths).map_err(|e| e.to_string())?;
                let adapters = crate::agents::build_adapters(&cfg);
                crate::indexer::refresh(&mut store, &adapters, &cfg).map_err(|e| e.to_string())
            })();
            let _ = tx.send(Msg::Refreshed(result));
        });
    }

    pub fn on_msg(&mut self, m: Msg) {
        match m {
            Msg::Dir(seq, listing) => self.browser_listing(seq, listing),
            Msg::Agents(reports, cache) => self.discovery_done(reports, cache),
            Msg::Launch(id, ev) => self.launch_event(id, ev),
            Msg::Clean(id, ev) => self.clean_event(id, ev),
            Msg::Restored(r) => self.quar_done(r),
            Msg::Refreshed(r) => {
                self.refreshing = false;
                match r {
                    Ok(s) if s.errors.is_empty() => {
                        self.info(format!("Index up to date: {} updated, {} unchanged, {} removed.", s.indexed, s.unchanged, s.removed))
                    }
                    Ok(s) => self.error(format!("Indexed with {} problem(s); first: {}", s.errors.len(), s.errors[0])),
                    Err(e) => self.error(format!("Indexing failed: {e}")),
                }
                self.reload();
            }
            Msg::Sync(state) => {
                let changed = matches!(state, SyncState::Updated { indexed, removed } if indexed + removed > 0);
                self.sync_state = state;
                if changed {
                    self.reload();
                }
            }
        }
        self.dirty = true;
    }

    // ---- selection ----

    pub fn selected(&self) -> Option<&Session> {
        if self.view == View::Projects && self.focus == 0 {
            return None;
        }
        let idx = if self.view == View::Projects { 0 } else { self.focus };
        self.panes.get(idx).and_then(Pane::selected)
    }

    fn move_sel(&mut self, delta: isize) {
        if self.view.is_aux() {
            let n = self.aux_len();
            if n > 0 {
                self.aux_sel = (self.aux_sel as isize + delta).clamp(0, n as isize - 1) as usize;
            }
            return;
        }
        if self.view == View::Projects && self.focus == 0 {
            if !self.projects.is_empty() {
                let max = self.projects.len() as isize - 1;
                self.project_sel = (self.project_sel as isize + delta).clamp(0, max) as usize;
                self.reload();
            }
        } else {
            let idx = if self.view == View::Projects { 0 } else { self.focus };
            if let Some(p) = self.panes.get_mut(idx) {
                p.move_by(delta);
            }
            self.load_more_if_needed();
        }
    }

    pub fn set_view(&mut self, v: View) {
        self.view = v;
        self.agent_filter = None;
        self.focus = 0;
        self.aux_sel = 0;
        self.aux_offset = 0;
        self.panes = vec![Pane::default()];
        self.page_limit = PAGE;
        self.reload();
    }

    /// Unified history limited to `agent` (used for agents without a dedicated view).
    pub fn show_agent_history(&mut self, agent: AgentId) {
        self.set_view(View::Unified);
        self.agent_filter = Some(agent);
        self.reload();
    }

    fn cycle_view(&mut self, step: isize) {
        let i = VIEWS.iter().position(|v| *v == self.view).unwrap_or(0) as isize;
        self.set_view(VIEWS[(i + step).rem_euclid(VIEWS.len() as isize) as usize]);
    }

    fn profile_arg(&self, s: &Session) -> Option<String> {
        let id = s.profile_id.as_ref()?;
        self.profiles.iter().find(|p| &p.id == id && p.config_dir.is_some()).map(|p| p.id.clone())
    }

    // ---- actions ----

    pub fn perform(&mut self, a: Action) {
        match a {
            Action::Stage => self.stage_selected(),
            Action::Unstage(i) => self.unstage(i),
            Action::StageMove(i, up) => self.move_staged(i, up),
            Action::StagedList => self.open_staging(),
            Action::StageNew => self.stage_new(),
            Action::StageSave => self.save_staged_as_workspace(),
            Action::LaunchPair => self.launch_staged(),
            Action::ClearPair => self.clear_staged(),
            Action::CancelLaunch => self.cancel_launch(),
            Action::SetMode(m) => self.set_pair_mode(m),
            Action::DismissTip => self.dismiss_tip(),
            Action::Settings => self.open_settings(),
            Action::Resume => self.resume_selected(),
            Action::Preview => self.open_preview(),
            Action::OpenFolder => self.open_folder(),
            Action::Favorite if self.project_focus() => self.toggle_project_favorite(),
            Action::Favorite => self.toggle_favorite(),
            Action::Alias if self.project_focus() => self.open_project_alias(),
            Action::Alias => self.open_alias(),
            Action::CopyId => self.copy_id(),
            Action::Delete => self.open_delete(),
            Action::Cleanup => self.open_cleanup(CleanTarget::All),
            Action::CleanAgent => self.cleanup_agent(),
            Action::CleanProject => self.cleanup_project(),
            Action::SelectAll => self.select_all(),
            Action::ClearSelection => self.clear_selection(),
            Action::ToggleMark => self.toggle_mark(),
            Action::ProjectView => self.focus = 1,
            Action::WsLaunch => self.aux_as(KeyCode::Enter),
            Action::WsEdit => self.aux_as(KeyCode::Char('e')),
            Action::WsRename => self.aux_as(KeyCode::Char('r')),
            Action::WsDuplicate => self.aux_as(KeyCode::Char('d')),
            Action::WsDelete => self.aux_as(KeyCode::Char('x')),
            Action::ActiveDetails => self.aux_as(KeyCode::Enter),
            Action::ActiveVerify => self.aux_as(KeyCode::Char('r')),
            Action::ActiveForget => self.aux_as(KeyCode::Char('x')),
            Action::NewSession => self.open_new_session(),
            Action::Workspace => self.open_workspace(),
            Action::Refresh => self.start_refresh(),
            Action::ToggleScope => self.toggle_scope(),
            Action::CycleArchive => self.cycle_archive(),
            Action::CycleSort => self.cycle_sort(),
            Action::Quarantine => self.open_quarantine(),
            Action::QuarantineBatch
            | Action::QuarantineAll
            | Action::QuarantineRestore
            | Action::QuarantineBack
            | Action::QuarantineClose => {}
            Action::AgentsRefresh => self.start_discovery(true),
            Action::AgentToggle => self.toggle_agent_enabled(),
            Action::AgentDetails => self.agent_details(),
            Action::AgentPath => self.open_agent_path(),
            Action::AgentHistory => self.agent_history(),
            Action::AgentNew => self.agent_new(),
            Action::Help => self.dialog = Some(Dialog::Help { scroll: 0 }),
            Action::Details => self.open_details(),
            Action::Theme => self.open_theme(),
        }
    }

    /// Runs the Active / Workspaces key handler for `code`, so menus use exactly the keyboard's implementation.
    fn aux_as(&mut self, code: KeyCode) {
        self.aux_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    fn open_details(&mut self) {
        if self.selected().is_some() || (self.view == View::Projects && self.focus == 0 && !self.projects.is_empty()) {
            self.dialog = Some(Dialog::Details);
        } else {
            self.error("No session selected.");
        }
    }

    fn open_theme(&mut self) {
        let sel = ThemeId::ALL.iter().position(|t| *t == self.theme.id).unwrap_or(0);
        self.dialog = Some(Dialog::Theme { sel, original: self.theme });
    }

    /// Writes `[ui] theme` to the config file, touching nothing else. Refuses to rewrite an invalid file.
    pub fn persist_theme(&mut self, id: ThemeId) -> std::result::Result<(), String> {
        let path = &self.paths.config_file;
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("could not read {}: {e}", path.display())),
        };
        Config::parse(&text).map_err(|e| format!("config has errors, theme not saved: {e}"))?;
        let updated = theme::set_ui_theme(&text, id.slug());
        Config::parse(&updated).map_err(|e| format!("refusing to write invalid config: {e}"))?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
        }
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, updated).map_err(|e| format!("could not write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("could not replace {}: {e}", path.display()))
    }

    fn resume_selected(&mut self) {
        if self.view == View::Projects && self.focus == 0 {
            self.focus = 1;
            return;
        }
        let Some(s) = self.selected().cloned() else {
            self.error("No session selected.");
            return;
        };
        self.resume_session(s);
    }

    /// The one resume entry point: history, dashboard and palette all pass through the same safety checks.
    pub(super) fn resume_session(&mut self, s: Session) {
        let issue = adapter_for(&self.adapters, s.agent).and_then(|a| a.resume_issue(&s, &self.profiles));
        match issue {
            None => {
                let dir = s.working_directory.clone().unwrap_or_default();
                self.do_resume(&s, dir);
            }
            Some(issue) => {
                let dir = match &issue {
                    ResumeIssue::MissingDirectory(d) => d.to_string_lossy().into_owned(),
                    _ => String::new(),
                };
                self.dialog = Some(Dialog::Resolve { session: s, issue, dir });
            }
        }
    }

    fn do_resume(&mut self, s: &Session, dir: PathBuf) {
        let profile = self.profile_arg(s);
        self.do_resume_with(s, dir, profile, false);
    }

    /// Resumes `s` in `dir`; unless `force`, a verified live launch of the same session raises a warning first.
    pub(super) fn do_resume_with(&mut self, s: &Session, dir: PathBuf, profile: Option<String>, force: bool) {
        let call = AgentCall { launch_id: None, agent: s.agent, dir, session: Some(s.native_id.clone()), profile };
        if let Err(e) = launch::resolve_call(&self.adapters, &call) {
            self.error(e.to_string());
            return;
        }
        self.next_post = PostLaunch {
            success: format!("Launched {} session in a new terminal tab (status: Starting). AgentTerm stays open.", s.agent.label()),
            ..Default::default()
        };
        self.launch_guarded(vec![call], None, force);
    }

    fn open_preview(&mut self) {
        let Some(s) = self.selected().cloned() else {
            self.error("No session selected.");
            return;
        };
        let Some(adapter) = adapter_for(&self.adapters, s.agent) else { return };
        match adapter.read_conversation(&s, 200) {
            Ok(messages) => {
                self.dialog = Some(Dialog::Preview { title: s.display_title().to_string(), messages, scroll: usize::MAX, cache: None })
            }
            Err(e) => self.error(e.to_string()),
        }
    }

    fn open_folder(&mut self) {
        let Some(dir) = self
            .selected()
            .and_then(|s| s.working_directory.clone())
            .or_else(|| (self.view == View::Projects).then(|| self.projects.get(self.project_sel).map(|p| p.directory.clone())).flatten())
        else {
            self.error("No working directory is known for this entry.");
            return;
        };
        if !dir.is_dir() {
            self.error(format!("Directory does not exist: {}", dir.display()));
            return;
        }
        let opener = if cfg!(windows) {
            "explorer"
        } else if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        match std::process::Command::new(opener).arg(&dir).spawn() {
            Ok(_) => self.info(format!("Opened {}", dir.display())),
            Err(e) => self.error(format!("Could not open folder: {e}")),
        }
    }

    fn toggle_favorite(&mut self) {
        let Some(s) = self.selected().cloned() else { return };
        match self.store.set_favorite(&s.internal_id, !s.favorite) {
            Ok(()) => {
                self.info(if s.favorite { "Removed from favorites." } else { "Added to favorites." });
                self.reload();
            }
            Err(e) => self.error(e.to_string()),
        }
    }

    fn open_new_session(&mut self) {
        let sel = self.selected().cloned();
        let agent = sel.as_ref().map(|s| s.agent).unwrap_or(match self.view {
            View::Claude => AgentId::CLAUDE,
            View::Dual if self.focus == 1 => AgentId::CLAUDE,
            _ => AgentId::CODEX,
        });
        let dir = sel
            .and_then(|s| s.working_directory.filter(|d| d.is_dir()))
            .or_else(|| self.focused_project_dir().filter(|d| d.is_dir()))
            .unwrap_or_else(|| self.cwd.clone());
        self.dialog = Some(Dialog::NewSession { agent, dir: dir.to_string_lossy().into_owned(), profile: None });
    }

    fn open_workspace(&mut self) {
        self.open_staging();
    }

    // ---- input ----

    pub fn on_key(&mut self, k: KeyEvent) {
        self.dirty = true;
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if self.dialog.is_none() && self.layout_mode == LayoutMode::TooSmall {
            // Nothing is visible, so only quitting is honored; no hidden actions.
            if matches!(k.code, KeyCode::Char('q') | KeyCode::Esc) {
                self.quit = true;
            }
            return;
        }
        if self.dialog.is_none() && self.menu.is_some() {
            self.menu_key(k);
            return;
        }
        if self.dialog.is_none() && !self.searching && k.code == KeyCode::Esc && self.launch.is_some() {
            self.cancel_launch();
            return;
        }
        if self.dialog.is_none() && !self.searching && k.code == KeyCode::Esc && self.clean.is_some() {
            self.cancel_clean();
            return;
        }
        if self.dialog.is_some() {
            self.dialog_key(k);
        } else if self.searching {
            self.search_key(k);
        } else {
            self.normal_key(k);
        }
    }

    fn search_key(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::Esc => {
                self.search.clear();
                self.searching = false;
                self.reload();
            }
            KeyCode::Enter => self.searching = false,
            KeyCode::Backspace => {
                self.search.pop();
                self.reload();
            }
            KeyCode::Up => self.move_sel(-1),
            KeyCode::Down => self.move_sel(1),
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.search.clear();
                self.reload();
            }
            KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) && self.search.chars().count() < 200 => {
                self.search.push(c);
                self.reload();
            }
            _ => {}
        }
    }

    fn normal_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let page = self.page.max(1) as isize;
        if self.view.is_aux() && self.aux_key(k) {
            return;
        }
        match k.code {
            KeyCode::Char('k') if ctrl => self.searching = true,
            KeyCode::Char('p') if ctrl => self.open_palette(),
            KeyCode::Char('n') if ctrl => self.open_new_session(),
            KeyCode::Char('w') if ctrl => self.open_workspace(),
            KeyCode::Char(c @ '0'..='9') => self.set_view(VIEWS[c as usize - '0' as usize]),
            KeyCode::Char('p') => self.open_profiles(),
            KeyCode::Char('S') => self.save_selection_as_workspace(),
            KeyCode::Char('+') => self.stage_selected(),
            KeyCode::Char('m') => self.toggle_mark(),
            KeyCode::Char('a') if ctrl => self.select_all(),
            KeyCode::Menu => self.open_menu_for_selection(),
            KeyCode::F(10) if k.modifiers.contains(KeyModifiers::SHIFT) => self.open_menu_for_selection(),
            KeyCode::Char('D') | KeyCode::Delete => self.open_delete(),
            KeyCode::Char('-') => self.clear_staged(),
            KeyCode::Char('V') => self.set_pair_mode(self.pair_mode.next_where(|m| self.mode_available(m, self.staged.len()))),
            KeyCode::Char('L') => self.launch_staged(),
            KeyCode::Char('W') => self.open_staging(),
            KeyCode::Char('/') => self.searching = true,
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('T') if self.tip_visible => self.dismiss_tip(),
            KeyCode::Char('f') if self.project_focus() => self.toggle_project_favorite(),
            KeyCode::Char('a') | KeyCode::F(2) if self.project_focus() => self.open_project_alias(),
            KeyCode::Char('f') => self.toggle_favorite(),
            KeyCode::Char('o') => self.open_folder(),
            KeyCode::Char('n') => self.open_new_session(),
            KeyCode::Char('w') => self.open_workspace(),
            KeyCode::Char('a') | KeyCode::F(2) => self.open_alias(),
            KeyCode::Char('?') | KeyCode::F(1) => self.dialog = Some(Dialog::Help { scroll: 0 }),
            KeyCode::Char('i') => self.open_details(),
            KeyCode::Char('t') | KeyCode::F(6) => self.open_theme(),
            KeyCode::F(5) if self.view == View::Agents => self.start_discovery(true),
            KeyCode::Char('R') | KeyCode::F(5) => self.start_refresh(),
            KeyCode::Char('C') => self.toggle_scope(),
            KeyCode::Char('U') => self.open_quarantine(),
            KeyCode::Char('B') => self.cycle_archive(),
            KeyCode::Char('O') => self.cycle_sort(),
            KeyCode::Char('P') => self.toggle_sync_pause(),
            KeyCode::F(3) => self.cycle_view(1),
            KeyCode::F(4) => self.cycle_view(-1),
            KeyCode::Enter => self.open_selected(),
            KeyCode::Char(' ') => self.open_preview(),
            KeyCode::Up => self.move_sel(-1),
            KeyCode::Down => self.move_sel(1),
            KeyCode::PageUp => self.move_sel(-page),
            KeyCode::PageDown => self.move_sel(page),
            KeyCode::Home => self.move_sel(isize::MIN / 2),
            KeyCode::End => self.move_sel(isize::MAX / 2),
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right => {
                if self.pane_count() > 1 {
                    self.focus = 1 - self.focus;
                }
            }
            KeyCode::Esc if !self.search.is_empty() => {
                self.search.clear();
                self.reload();
            }
            KeyCode::Esc if !self.marked.is_empty() => self.clear_selection(),
            KeyCode::Esc if self.view == View::Projects && self.focus == 1 => self.focus = 0,
            _ => {}
        }
    }

    fn project_focus(&self) -> bool {
        self.view == View::Projects && self.focus == 0 && !self.projects.is_empty()
    }

    fn focused_project_dir(&self) -> Option<PathBuf> {
        self.project_focus().then(|| self.projects.get(self.project_sel).map(|p| p.directory.clone())).flatten()
    }

    fn toggle_project_favorite(&mut self) {
        let Some(dir) = self.focused_project_dir() else { return };
        let now = !self.project_meta.get(&dir).is_some_and(|m| m.favorite);
        match self.project_meta.set_favorite(&dir, now) {
            Ok(()) => {
                self.info(if now { "Project added to favorites." } else { "Project removed from favorites." });
                self.reload();
            }
            Err(e) => self.error(e.to_string()),
        }
    }

    fn open_project_alias(&mut self) {
        if let Some(dir) = self.focused_project_dir() {
            let text = self.project_meta.get(&dir).and_then(|m| m.alias.clone()).unwrap_or_default();
            self.dialog = Some(Dialog::ProjectAlias { dir, text });
        }
    }

    fn open_alias(&mut self) {
        match self.selected() {
            Some(s) => self.dialog = Some(Dialog::Alias { id: s.internal_id.clone(), text: s.alias.clone().unwrap_or_default() }),
            None => self.error("No session selected."),
        }
    }

    fn dialog_key(&mut self, k: KeyEvent) {
        let Some(mut dialog) = self.dialog.take() else { return };
        let mut keep = true;
        match &mut dialog {
            Dialog::Help { scroll } => match k.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::F(1) | KeyCode::Char('q' | '?') => keep = false,
                KeyCode::Up => *scroll = scroll.saturating_sub(1),
                KeyCode::Down => *scroll = scroll.saturating_add(1),
                KeyCode::PageUp => *scroll = scroll.saturating_sub(self.dialog_page),
                KeyCode::PageDown => *scroll = scroll.saturating_add(self.dialog_page),
                KeyCode::Home => *scroll = 0,
                KeyCode::End => *scroll = usize::MAX,
                _ => {}
            },
            Dialog::Details => match k.code {
                KeyCode::Esc | KeyCode::Char('q' | 'i') => keep = false,
                KeyCode::Enter => {
                    keep = false;
                    self.dialog = None;
                    self.resume_selected();
                    if self.dialog.is_some() {
                        return;
                    }
                }
                KeyCode::Char(' ') => {
                    keep = false;
                    self.open_preview();
                    if self.dialog.is_some() {
                        return;
                    }
                }
                _ => {}
            },
            Dialog::Theme { sel, original } => {
                let n = ThemeId::ALL.len();
                let mut chosen = None;
                match k.code {
                    KeyCode::Up | KeyCode::Char('k') => *sel = sel.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => *sel = (*sel + 1).min(n - 1),
                    KeyCode::Home => *sel = 0,
                    KeyCode::End => *sel = n - 1,
                    KeyCode::Char(c @ '1'..='9') if (c as usize - '1' as usize) < n => *sel = c as usize - '1' as usize,
                    KeyCode::Enter => chosen = Some(ThemeId::ALL[*sel]),
                    KeyCode::Esc | KeyCode::F(6) | KeyCode::Char('q') => {
                        self.theme = *original;
                        keep = false;
                    }
                    _ => {}
                }
                if keep {
                    // Live preview of the highlighted entry.
                    self.theme = self.theme.with_id(ThemeId::ALL[*sel]);
                }
                if let Some(id) = chosen {
                    keep = false;
                    self.theme = self.theme.with_id(id);
                    match self.persist_theme(id) {
                        Ok(()) => self.info(format!("Theme set to {} and saved.", id.label())),
                        Err(e) => self.error(format!("Theme applied for this session only: {e}")),
                    }
                }
            }
            Dialog::Preview { scroll, .. } => match k.code {
                KeyCode::Esc | KeyCode::Char('q' | ' ') | KeyCode::Enter => keep = false,
                KeyCode::Up => *scroll = scroll.saturating_sub(1),
                KeyCode::Down => *scroll = scroll.saturating_add(1),
                KeyCode::PageUp => *scroll = scroll.saturating_sub(self.dialog_page),
                KeyCode::PageDown => *scroll = scroll.saturating_add(self.dialog_page),
                KeyCode::Home => *scroll = 0,
                KeyCode::End => *scroll = usize::MAX,
                _ => {}
            },
            Dialog::Alias { id, text } => match k.code {
                KeyCode::Esc => keep = false,
                KeyCode::Enter => {
                    match self.store.set_alias(id, text) {
                        Ok(()) => {
                            self.info("Alias saved.");
                            self.reload();
                        }
                        Err(e) => self.error(e.to_string()),
                    }
                    keep = false;
                }
                c => edit_text(text, c, k.modifiers),
            },
            Dialog::NewSession { agent, dir, profile } => match k.code {
                KeyCode::Esc => keep = false,
                KeyCode::Tab | KeyCode::BackTab => {
                    *agent = if *agent == AgentId::CODEX { AgentId::CLAUDE } else { AgentId::CODEX };
                    *profile = None;
                }
                KeyCode::F(2) => *profile = self.next_profile(*agent, profile.as_deref()),
                KeyCode::F(3) => {
                    let (target, start) = (BrowseTarget::NewSession { agent: *agent, profile: profile.clone() }, dir.clone());
                    self.open_browser(target, &start);
                    return;
                }
                KeyCode::Enter => {
                    let call = AgentCall {
                        launch_id: None,
                        agent: *agent,
                        dir: PathBuf::from(dir.trim()),
                        session: None,
                        profile: profile.clone(),
                    };
                    match launch::resolve_call(&self.adapters, &call) {
                        Ok(_) => {
                            self.next_post = PostLaunch {
                                success: format!("Started a new {} session in a new terminal tab (status: Starting).", agent.label()),
                                ..Default::default()
                            };
                            keep = !self.launch_guarded(vec![call], None, false);
                        }
                        Err(e) => self.error(e.to_string()),
                    }
                }
                c => edit_text(dir, c, k.modifiers),
            },
            Dialog::Resolve { session, issue, dir } => match k.code {
                KeyCode::Esc => keep = false,
                KeyCode::Enter => match issue {
                    ResumeIssue::ArchivedSession => {
                        keep = false;
                        self.error("Archived sessions cannot be resumed from AgentTerm; restore the session in the agent first.");
                    }
                    ResumeIssue::ProfileMismatch { .. } => {
                        keep = false;
                        self.error("Not launched: the session belongs to a different account. Switch accounts with claude-swap yourself, then retry.");
                    }
                    ResumeIssue::UnknownOwnership { .. } => {
                        let (s, d) = (session.clone(), session.working_directory.clone().unwrap_or_default());
                        keep = false;
                        self.do_resume(&s, d);
                    }
                    _ => {
                        let d = PathBuf::from(dir.trim());
                        if d.is_dir() {
                            let s = session.clone();
                            keep = false;
                            self.do_resume(&s, d);
                        } else {
                            self.error("That directory does not exist.");
                        }
                    }
                },
                c if !matches!(
                    issue,
                    ResumeIssue::ProfileMismatch { .. } | ResumeIssue::UnknownOwnership { .. } | ResumeIssue::ArchivedSession
                ) =>
                {
                    edit_text(dir, c, k.modifiers)
                }
                _ => {}
            },
            Dialog::ActiveWarn { calls, workspace, .. } => match k.code {
                KeyCode::Esc | KeyCode::Char('q') => keep = false,
                KeyCode::Enter => {
                    let (calls, ws) = (calls.clone(), workspace.clone());
                    if self.launch_guarded(calls, ws, true) {
                        keep = false;
                    }
                }
                _ => {}
            },
            Dialog::Delete { plan, typed } => keep = self.delete_key(plan, typed, k),
            Dialog::Quarantine(d) => keep = self.quar_key(d, k),
            Dialog::Cleanup(d) => keep = self.cleanup_key(d, k),
            Dialog::Working { .. } => {
                if k.code == KeyCode::Esc {
                    self.cancel_clean();
                    keep = false;
                }
            }
            Dialog::Profiles { session, sel } => keep = self.profiles_key(session, sel, k),
            Dialog::AgentPath { agent, text } => keep = self.agent_path_key(*agent, text, k),
            Dialog::WsName { purpose, text } => keep = self.ws_name_key(purpose, text, k),
            Dialog::WsEdit { ws, is_new, row, editing } => keep = self.ws_edit_key(ws, *is_new, row, editing, k),
            Dialog::WsPick(p) => keep = self.ws_pick_key(p, k),
            Dialog::DirBrowser(b) => keep = self.browser_key(b, k),
            Dialog::ProjectAlias { dir, text } => match k.code {
                KeyCode::Esc => keep = false,
                KeyCode::Enter => {
                    match self.project_meta.set_alias(dir, text) {
                        Ok(()) => self.info("Project alias saved."),
                        Err(e) => self.error(e.to_string()),
                    }
                    keep = false;
                    self.reload();
                }
                c => edit_text(text, c, k.modifiers),
            },
            Dialog::Palette { query, sel } => keep = self.palette_key(query, sel, k),
            Dialog::Settings { sel, edit, note } => keep = self.settings_key(sel, edit, note, k),
            Dialog::Export(d) => keep = self.export_key(d, k),
            Dialog::Info { .. } => {
                if matches!(k.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q' | 'i')) {
                    keep = false;
                }
            }
            Dialog::Confirm { action, .. } => match k.code {
                KeyCode::Char('y') | KeyCode::Enter => {
                    let action = action.clone();
                    self.confirmed(action);
                    keep = false;
                }
                KeyCode::Esc | KeyCode::Char('n' | 'q') => keep = false,
                _ => {}
            },
            Dialog::Staging => keep = self.staging_key(k),
        }
        if keep && self.dialog.is_none() {
            self.dialog = Some(dialog);
        }
    }

    pub(super) fn hit_at(&self, col: u16, row: u16) -> Option<Hit> {
        self.hits.iter().rev().find(|(r, _)| col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height).map(|(_, h)| *h)
    }

    fn pane_at(&self, col: u16, row: u16) -> Option<usize> {
        self.pane_areas.iter().find(|(r, _)| col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height).map(|(_, f)| *f)
    }

    pub fn on_mouse(&mut self, m: MouseEvent) {
        // Pointer motion and button releases change nothing on screen: no redraw (idle cost stays near zero while the
        // mouse moves over the terminal).
        if matches!(m.kind, MouseEventKind::Moved | MouseEventKind::Up(_) | MouseEventKind::Drag(_)) {
            return;
        }
        self.dirty = true;
        if self.layout_mode == LayoutMode::TooSmall && self.dialog.is_none() {
            return;
        }
        if self.dialog.is_none() && self.menu_mouse(m) {
            return;
        }
        match m.kind {
            MouseEventKind::Down(MouseButton::Right) => {
                if self.dialog.is_none() && self.hit_at(m.column, m.row) != Some(Hit::Search) {
                    self.searching = false;
                    self.open_context_menu(m.column, m.row);
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = m.kind == MouseEventKind::ScrollUp;
                let d: isize = if up { -3 } else { 3 };
                match &mut self.dialog {
                    Some(Dialog::Preview { scroll, .. } | Dialog::Help { scroll }) => {
                        *scroll = if up { scroll.saturating_sub(3) } else { scroll.saturating_add(3) }
                    }
                    Some(Dialog::Theme { .. }) => {
                        self.dialog_key(KeyEvent::new(if up { KeyCode::Up } else { KeyCode::Down }, KeyModifiers::NONE))
                    }
                    Some(_) => {}
                    None => {
                        // The list under the pointer scrolls and takes focus.
                        if let Some(f) = self.pane_at(m.column, m.row) {
                            self.focus = f;
                        }
                        self.move_sel(d);
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let hit = self.hit_at(m.column, m.row);
                if self.dialog.is_some() {
                    self.dialog_click(hit);
                    return;
                }
                let Some(hit) = hit else {
                    if let Some(f) = self.pane_at(m.column, m.row) {
                        self.focus = f;
                    }
                    return;
                };
                if hit != Hit::Search {
                    self.searching = false;
                }
                let double = self.last_click.is_some_and(|(t, h)| h == hit && t.elapsed().as_millis() < 450);
                self.last_click = Some((Instant::now(), hit));
                match hit {
                    Hit::Tab(v) => self.set_view(v),
                    Hit::AgentChip(a) => self.show_agent_history(a),
                    Hit::Search => self.searching = true,
                    Hit::Action(a) => self.perform(a),
                    Hit::PaneSwitch(i) => self.focus = i.min(self.pane_count().saturating_sub(1).max(1)),
                    Hit::Project(i) => {
                        self.focus = 0;
                        self.project_sel = i;
                        self.reload();
                        if double {
                            self.focus = 1;
                        }
                    }
                    Hit::Row { pane, index } => {
                        self.click_row(pane, index, m.modifiers);
                        // A modified click only selects; double-click resumes.
                        if double && !m.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::SHIFT) {
                            self.open_selected();
                        }
                    }
                    Hit::Aux(i) => {
                        self.aux_sel = i.min(self.aux_len().saturating_sub(1));
                        if double {
                            self.aux_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                        }
                    }
                    Hit::ThemeItem(_) | Hit::Pick(_) | Hit::Dismiss | Hit::Noop => {}
                }
            }
            _ => {}
        }
    }

    fn dialog_click(&mut self, hit: Option<Hit>) {
        match hit {
            Some(Hit::Dismiss) => {
                self.dialog_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
            }
            Some(Hit::Pick(i)) if matches!(self.dialog, Some(Dialog::Staging)) => {
                self.staged_sel = i.min(self.staged.len().saturating_sub(1));
            }
            // The selection dialog's own controls: the same actions the keys perform.
            Some(Hit::Action(a)) if matches!(self.dialog, Some(Dialog::Staging)) => {
                if a == Action::StageSave {
                    self.save_staged_as_workspace();
                } else {
                    self.perform(a);
                }
            }
            Some(Hit::Pick(i)) if matches!(self.dialog, Some(Dialog::Quarantine(_))) => self.quar_op(QuarOp::Pick(i)),
            Some(Hit::Action(a)) if matches!(self.dialog, Some(Dialog::Quarantine(_))) => {
                if let Some(op) = QuarOp::from_action(a) {
                    self.quar_op(op);
                }
            }
            Some(Hit::Pick(i)) if matches!(self.dialog, Some(Dialog::Cleanup(_))) => {
                if let Some(Dialog::Cleanup(mut d)) = self.dialog.take()
                    && self.cleanup_activate(&mut d, i)
                    && self.dialog.is_none()
                {
                    self.dialog = Some(Dialog::Cleanup(d));
                }
            }
            Some(Hit::Pick(i)) if matches!(self.dialog, Some(Dialog::WsPick(_))) => {
                let double = self.last_click.is_some_and(|(t, h)| h == Hit::Pick(i) && t.elapsed().as_millis() < 450);
                self.last_click = Some((Instant::now(), Hit::Pick(i)));
                if let Some(Dialog::WsPick(p)) = &mut self.dialog {
                    p.sel = i.min(p.rows.len().saturating_sub(1));
                    p.preview.clear();
                }
                self.pick_preview();
                if double {
                    self.dialog_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
            }
            Some(Hit::Pick(i)) if matches!(self.dialog, Some(Dialog::Palette { .. } | Dialog::Settings { .. })) => {
                let double = self.last_click.is_some_and(|(t, h)| h == Hit::Pick(i) && t.elapsed().as_millis() < 450);
                self.last_click = Some((Instant::now(), Hit::Pick(i)));
                match &mut self.dialog {
                    Some(Dialog::Palette { query, sel }) => *sel = i.min(palette_items(query).len().saturating_sub(1)),
                    Some(Dialog::Settings { sel, edit: None, .. }) => *sel = i.min(crate::settings::ALL.len() - 1),
                    _ => {}
                }
                if double {
                    self.dialog_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
            }
            Some(Hit::Pick(i)) if matches!(self.dialog, Some(Dialog::DirBrowser(_))) => {
                let double = self.last_click.is_some_and(|(t, h)| h == Hit::Pick(i) && t.elapsed().as_millis() < 450);
                self.last_click = Some((Instant::now(), Hit::Pick(i)));
                if let Some(Dialog::DirBrowser(b)) = &mut self.dialog {
                    b.sel = i.min(b.rows.len().saturating_sub(1));
                }
                if double {
                    self.dialog_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
            }
            Some(Hit::ThemeItem(i)) => {
                let double = self.last_click.is_some_and(|(t, h)| h == Hit::ThemeItem(i) && t.elapsed().as_millis() < 450);
                self.last_click = Some((Instant::now(), Hit::ThemeItem(i)));
                if let Some(Dialog::Theme { sel, .. }) = &mut self.dialog {
                    *sel = i.min(ThemeId::ALL.len() - 1);
                    self.theme = self.theme.with_id(ThemeId::ALL[*sel]);
                }
                if double {
                    self.dialog_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
            }
            _ => {}
        }
    }
}

pub fn describe_issue(i: &ResumeIssue) -> String {
    match i {
        ResumeIssue::UnknownDirectory => "the working directory is unknown".into(),
        ResumeIssue::MissingDirectory(d) => format!("directory no longer exists ({})", d.display()),
        ResumeIssue::ArchivedSession => "the session is archived; restore it in the agent first (resume would not find it)".into(),
        ResumeIssue::ProfileMismatch { owner, active } => {
            format!("session is attributed to account '{owner}' but claude-swap reports '{active}' as active; launching is blocked")
        }
        ResumeIssue::UnknownOwnership { active } => {
            format!("the session's account is unknown; it would run under '{active}' (as reported by claude-swap)")
        }
    }
}

fn edit_text(text: &mut String, code: KeyCode, mods: KeyModifiers) {
    match code {
        KeyCode::Backspace => {
            text.pop();
        }
        KeyCode::Char('u') if mods.contains(KeyModifiers::CONTROL) => text.clear(),
        KeyCode::Char(c) if !mods.contains(KeyModifiers::CONTROL) && text.chars().count() < 512 && !c.is_control() => text.push(c),
        _ => {}
    }
}
