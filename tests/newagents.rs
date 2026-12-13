//! Gemini CLI and OpenCode adapters on synthetic fixtures that follow the verified upstream storage formats (see the
//! module docs of `agents::gemini` and `agents::opencode`). Neither tool is installed or run; nothing here proves
//! runtime compatibility with a real installation.
mod common;
use agentterm::agents::{AgentAdapter, Capability, Content, ResumeRequest, build_adapters, require_capability};
use agentterm::config::Config;
use agentterm::deletion::{Block, Guards, Mode, Scope, build_plan};
use agentterm::domain::AgentId;
use agentterm::procscan::ProcessLister;
use agentterm::registry::{Probe, ProcessProbe, now_secs};
use agentterm::storage::{Filter, Store};
use common::{key, pump, render, setup_rx};
use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use rusqlite::Connection;
use std::fs;
use std::path::{Path, PathBuf};

fn gid() -> AgentId {
    AgentId::new("gemini").unwrap()
}
fn oid() -> AgentId {
    AgentId::new("opencode").unwrap()
}

struct Env {
    _t: tempfile::TempDir,
    root: PathBuf,
    cfg: Config,
}

fn env_with(extra: &str) -> Env {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().to_path_buf();
    let cfg = Config::parse(&format!(
        "[agents.gemini]\nhome = '{}'\n{extra}\n[agents.opencode]\nhome = '{}'\n[agents.codex]\nhome = '{}'\n[agents.claude]\nhome = '{}'\n",
        root.join("gemini").display(),
        root.join("opencode").display(),
        root.join("codex").display(),
        root.join("claude").display()
    ))
    .unwrap();
    Env { _t: t, root, cfg }
}

fn gemini_adapter(e: &Env) -> Box<dyn AgentAdapter> {
    Box::new(agentterm::agents::gemini::GeminiAdapter::new(&e.cfg))
}
fn opencode_adapter(e: &Env) -> Box<dyn AgentAdapter> {
    Box::new(agentterm::agents::opencode::OpenCodeAdapter::new(&e.cfg))
}

fn gemini_session(e: &Env, slug: &str, project: &Path, id: &str, lines: &[&str]) -> PathBuf {
    let dir = e.root.join("gemini/tmp").join(slug);
    fs::create_dir_all(dir.join("chats")).unwrap();
    fs::write(dir.join(".project_root"), project.display().to_string()).unwrap();
    let p = dir.join("chats").join(format!("session-2026-12-09T10-00-{}.jsonl", &id[..8]));
    let mut text = format!(
        "{{\"sessionId\":\"{id}\",\"projectHash\":\"h\",\"startTime\":\"2026-12-09T10:00:00.000Z\",\"lastUpdated\":\"2026-12-09T10:05:00.000Z\"}}\n"
    );
    for l in lines {
        text.push_str(l);
        text.push('\n');
    }
    fs::write(&p, text).unwrap();
    p
}

const U1: &str =
    "{\"id\":\"m1\",\"timestamp\":\"2026-12-09T10:00:01Z\",\"type\":\"user\",\"content\":[{\"text\":\"explain the quokka parser\"}]}";
const G1: &str = "{\"id\":\"m2\",\"timestamp\":\"2026-12-09T10:00:02Z\",\"type\":\"gemini\",\"content\":\"The parser reads wombat tokens.\",\"model\":\"gemini-2.5-pro\",\"tokens\":null}";
const INFO: &str = "{\"id\":\"m3\",\"timestamp\":\"2026-12-09T10:00:03Z\",\"type\":\"info\",\"content\":\"update available\"}";

const ID_A: &str = "aaaaaaaa-1111-4000-8000-000000000001";
const ID_B: &str = "bbbbbbbb-2222-4000-8000-000000000002";

fn project(e: &Env, name: &str) -> PathBuf {
    let p = e.root.join(name);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn all_four_production_adapters_register_with_honest_capabilities() {
    let e = env_with("");
    let adapters = build_adapters(&e.cfg);
    let ids: Vec<&str> = adapters.iter().map(|a| a.kind().as_str()).collect();
    // The four history-capable agents first, then the launch-only built-ins (no history, resume or deletion).
    assert_eq!(ids, ["codex", "claude", "gemini", "opencode", "copilot", "qwen", "aider"]);
    for id in [gid(), oid()] {
        let a = adapters.iter().find(|a| a.kind() == id).unwrap();
        let caps = a.capabilities();
        for c in [Capability::DiscoverSessions, Capability::ReadHistory, Capability::NewSession, Capability::ResumeSession] {
            assert!(caps.contains(&c), "{id} {c:?}");
        }
        assert!(!caps.contains(&Capability::DeleteSession), "deletion contract is not verified for {id}");
        assert!(require_capability(&adapters, id, Capability::DeleteSession).is_err());
    }
    // Live monitoring only where individual files can be re-read (Gemini JSONL), never for the OpenCode database.
    assert!(adapters[2].capabilities().contains(&Capability::LiveMonitor));
    assert!(!adapters[3].capabilities().contains(&Capability::LiveMonitor));
    assert_eq!(adapters[2].kind().label(), "Gemini CLI");
    assert_eq!(adapters[3].kind().label(), "OpenCode");
}

#[test]
fn gemini_sessions_parse_with_project_model_and_identity_isolation() {
    let e = env_with("");
    let (pa, pb) = (project(&e, "proj-a"), project(&e, "proj-b"));
    gemini_session(
        &e,
        "proj-a",
        &pa,
        ID_A,
        &[U1, G1, INFO, "not json at all", "{\"$set\":{\"lastUpdated\":\"2026-12-09T10:09:00Z\"}}", "{\"$rewindTo\":\"m3\"}"],
    );
    // The very same session id in another project must stay a separate session.
    gemini_session(&e, "proj-b", &pb, ID_A, &[U1, G1]);
    // A subagent chat one level deeper and a record stream without a session id are not conversations.
    let deep = e.root.join("gemini/tmp/proj-a/chats").join(ID_B);
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("sub.jsonl"), format!("{{\"sessionId\":\"{ID_B}\",\"kind\":\"subagent\"}}\n{U1}\n")).unwrap();
    fs::write(e.root.join("gemini/tmp/proj-a/chats/session-2026-12-09T11-00-ffffffff.jsonl"), format!("{U1}\n{G1}\n")).unwrap();
    let a = gemini_adapter(&e);
    let files = a.discover_sessions();
    assert_eq!(files.len(), 3, "subagent file is not discovered: {files:?}");
    let parsed: Vec<_> = files.iter().filter_map(|f| a.read_session(f, Content::Index).unwrap()).collect();
    assert_eq!(parsed.len(), 2, "the stream without a session id is skipped");
    let s = parsed.iter().find(|p| p.session.working_directory.as_deref() == Some(pa.as_path())).unwrap();
    assert_eq!(s.session.native_id, ID_A);
    assert_eq!(s.session.agent, gid());
    assert_eq!(s.session.title.as_deref(), Some("explain the quokka parser"));
    assert_eq!((s.session.message_count, s.session.model.as_deref(), s.session.provider.as_deref()), (2, Some("gemini-2.5-pro"), None));
    assert_eq!(s.session.project_name.as_deref(), Some("proj-a"));
    assert_eq!(s.messages.len(), 2, "info records and the corrupt line are not messages");
    let ids: std::collections::HashSet<_> = parsed.iter().map(|p| p.session.internal_id.clone()).collect();
    assert_eq!(ids.len(), 2, "same native id in two projects gives two identities");
}

#[test]
fn gemini_legacy_json_documents_and_unknown_formats_are_handled_conservatively() {
    let e = env_with("");
    let p = project(&e, "legacy");
    let dir = e.root.join("gemini/tmp/legacy");
    fs::create_dir_all(dir.join("chats")).unwrap();
    fs::write(dir.join(".project_root"), p.display().to_string()).unwrap();
    fs::write(
        dir.join("chats/session-2026-12-01T09-00-cccccccc.json"),
        format!("{{\"sessionId\":\"cccccccc-0000-4000-8000-000000000003\",\"startTime\":\"2026-12-01T09:00:00Z\",\"summary\":\"Legacy talk\",\"messages\":[{U1},{G1}]}}"),
    )
    .unwrap();
    fs::write(dir.join("chats/session-2026-12-01T09-01-dddddddd.json"), "{ this is not json").unwrap();
    fs::write(dir.join("chats/session-2026-12-01T09-02-eeeeeeee.json"), "{\"unexpected\": {\"layout\": 7}}").unwrap();
    fs::write(dir.join("chats/notes.txt"), "ignored").unwrap();
    let a = gemini_adapter(&e);
    let files = a.discover_sessions();
    assert_eq!(files.len(), 3);
    let parsed: Vec<_> = files.iter().filter_map(|f| a.read_session(f, Content::Index).unwrap()).collect();
    assert_eq!(parsed.len(), 1, "unknown or corrupt layouts are skipped, never guessed");
    assert_eq!(parsed[0].session.title.as_deref(), Some("Legacy talk"));
    // Without the project marker the directory stays unknown and resume is refused with an explanation.
    fs::remove_file(dir.join(".project_root")).unwrap();
    let again = a
        .read_session(
            &files.iter().find(|f| f.path.extension().unwrap() == "json" && f.path.to_string_lossy().contains("cccccccc")).unwrap().clone(),
            Content::None,
        )
        .unwrap()
        .unwrap();
    assert!(again.session.working_directory.is_none());
    assert!(a.resume_issue(&again.session, &[]).is_some());
}

fn standin(e: &Env, name: &str) -> PathBuf {
    let p = e.root.join(format!("{name}.cmd"));
    fs::write(&p, "@echo off\r\necho 1.0.0\r\n").unwrap();
    p
}

#[test]
fn native_launch_specs_use_verified_arguments_and_structured_args() {
    let e0 = env_with("");
    let (g, o) = (gemini_adapter(&e0), opencode_adapter(&e0));
    let proj = project(&e0, "w");
    // Missing installation is an explicit error, never a guessed path.
    let missing = ResumeRequest { native_id: ID_A.into(), profile: None, cwd: Some(proj.clone()) };
    if agentterm::agents::resolve_cataloged("gemini", None).is_none() {
        assert!(g.create_resume_launch_spec(&missing).is_err());
    }
    // With an explicit executable the specs are exactly the documented invocations.
    let e = env_with("");
    let gx = standin(&e, "gem");
    let ox = standin(&e, "opc");
    let cfg =
        Config::parse(&format!("[agents.gemini]\nexecutable = '{}'\n[agents.opencode]\nexecutable = '{}'\n", gx.display(), ox.display()))
            .unwrap();
    let g = agentterm::agents::gemini::GeminiAdapter::new(&cfg);
    let o2 = agentterm::agents::opencode::OpenCodeAdapter::new(&cfg);
    let req = ResumeRequest { native_id: ID_A.into(), profile: None, cwd: Some(proj.clone()) };
    let spec = g.create_resume_launch_spec(&req).unwrap();
    assert_eq!(
        (spec.program.clone(), spec.args.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>()),
        (gx.clone(), vec!["--resume".to_string(), ID_A.to_string()])
    );
    assert_eq!(spec.cwd.as_deref(), Some(proj.as_path()));
    let spec = o2.create_resume_launch_spec(&ResumeRequest { native_id: "ses_abc123".into(), ..req.clone() }).unwrap();
    assert_eq!(
        (spec.program, spec.args.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>()),
        (ox.clone(), vec!["--session".to_string(), "ses_abc123".to_string()])
    );
    assert!(g.create_new_session_launch_spec(&proj, None).unwrap().args.is_empty());
    assert!(o2.create_new_session_launch_spec(&proj, None).unwrap().args.is_empty());
    // Hostile ids and unknown directories are rejected before anything is built.
    for bad in ["--version", "a b", "x;calc", "", "../x"] {
        assert!(g.create_resume_launch_spec(&ResumeRequest { native_id: bad.into(), ..req.clone() }).is_err(), "{bad:?}");
        assert!(o2.create_resume_launch_spec(&ResumeRequest { native_id: bad.into(), ..req.clone() }).is_err(), "{bad:?}");
    }
    assert!(g.create_resume_launch_spec(&ResumeRequest { cwd: None, ..req.clone() }).is_err(), "Gemini resume is project scoped");
    assert!(g.create_new_session_launch_spec(&e.root.join("nope"), None).is_err());
    let _ = o;
}

fn opencode_db(e: &Env) -> Connection {
    let dir = e.root.join("opencode");
    fs::create_dir_all(&dir).unwrap();
    let c = Connection::open(dir.join("opencode.db")).unwrap();
    c.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
    // The initial migration of upstream v1.18.15, verbatim apart from formatting.
    c.execute_batch(
        "CREATE TABLE `project` (`id` text PRIMARY KEY, `worktree` text NOT NULL, `vcs` text, `name` text, `icon_url` text, `icon_color` text, `time_created` integer NOT NULL, `time_updated` integer NOT NULL, `time_initialized` integer, `sandboxes` text NOT NULL);
         CREATE TABLE `session` (`id` text PRIMARY KEY, `project_id` text NOT NULL, `parent_id` text, `slug` text NOT NULL, `directory` text NOT NULL, `title` text NOT NULL, `version` text NOT NULL, `share_url` text, `summary_additions` integer, `summary_deletions` integer, `summary_files` integer, `summary_diffs` text, `revert` text, `permission` text, `time_created` integer NOT NULL, `time_updated` integer NOT NULL, `time_compacting` integer, `time_archived` integer);
         CREATE TABLE `message` (`id` text PRIMARY KEY, `session_id` text NOT NULL, `time_created` integer NOT NULL, `time_updated` integer NOT NULL, `data` text NOT NULL);
         CREATE TABLE `part` (`id` text PRIMARY KEY, `message_id` text NOT NULL, `session_id` text NOT NULL, `time_created` integer NOT NULL, `time_updated` integer NOT NULL, `data` text NOT NULL);",
    )
    .unwrap();
    c
}

fn oc_session(c: &Connection, id: &str, dir: &str, parent: Option<&str>, archived: Option<i64>, updated: i64) {
    c.execute(
        "INSERT INTO session(id, project_id, parent_id, slug, directory, title, version, time_created, time_updated, time_archived) VALUES (?1,'p1',?2,'s',?3,?4,'1.0',?5,?6,?7)",
        rusqlite::params![id, parent, dir, format!("Title of {id}"), updated - 1000, updated, archived],
    )
    .unwrap();
}

fn oc_msg(c: &Connection, session: &str, mid: &str, t: i64, data: &str, text: Option<&str>) {
    c.execute(
        "INSERT INTO message(id, session_id, time_created, time_updated, data) VALUES (?1,?2,?3,?3,?4)",
        rusqlite::params![mid, session, t, data],
    )
    .unwrap();
    if let Some(text) = text {
        let part = serde_json::json!({"type":"text","text":text}).to_string();
        c.execute(
            "INSERT INTO part(id, message_id, session_id, time_created, time_updated, data) VALUES (?1,?2,?3,?4,?4,?5)",
            rusqlite::params![format!("prt_{mid}"), mid, session, t, part],
        )
        .unwrap();
    }
}

const NOW_MS: i64 = 1_796_000_000_000;

fn opencode_fixture(e: &Env) -> Connection {
    let c = opencode_db(e);
    let dir = e.root.join("proj-oc").display().to_string().replace('\\', "/");
    fs::create_dir_all(e.root.join("proj-oc")).unwrap();
    oc_session(&c, "ses_aaa111", &dir, None, None, NOW_MS);
    oc_msg(
        &c,
        "ses_aaa111",
        "msg_1",
        1,
        "{\"role\":\"user\",\"model\":{\"providerID\":\"anthropic\",\"modelID\":\"claude-x\"}}",
        Some("how do I tune the kiwi cache"),
    );
    oc_msg(
        &c,
        "ses_aaa111",
        "msg_2",
        2,
        "{\"role\":\"assistant\",\"providerID\":\"openai\",\"modelID\":\"gpt-y\"}",
        Some("Use a bounded kiwi cache."),
    );
    oc_msg(&c, "ses_aaa111", "msg_3", 3, "{broken", Some("never shown"));
    oc_msg(&c, "ses_aaa111", "msg_4", 4, "{\"role\":\"assistant\"}", None);
    oc_session(&c, "ses_child1", &dir, Some("ses_aaa111"), None, NOW_MS);
    oc_msg(&c, "ses_child1", "msg_c", 1, "{\"role\":\"user\"}", Some("subagent text"));
    oc_session(&c, "ses_arch1", &dir, None, Some(5), NOW_MS);
    oc_msg(&c, "ses_arch1", "msg_a", 1, "{\"role\":\"user\"}", Some("archived text"));
    oc_session(&c, "ses_bbb222", "D:/other/place", None, None, NOW_MS - 5000);
    oc_msg(&c, "ses_bbb222", "msg_b", 1, "{\"role\":\"user\",\"model\":{\"modelID\":\"only-a-model\"}}", Some("second project question"));
    c
}

#[test]
fn opencode_reads_the_verified_sqlite_schema_read_only_with_provider_and_model() {
    let e = env_with("");
    let c = opencode_fixture(&e);
    let db = e.root.join("opencode/opencode.db");
    let a = opencode_adapter(&e);
    c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    let before = fs::read(&db).unwrap();
    // A writer holding an open transaction in WAL mode does not block reads.
    c.execute_batch("BEGIN IMMEDIATE;").unwrap();
    let files = a.discover_sessions();
    assert_eq!(files.len(), 2, "child and archived sessions are not listed: {files:?}");
    let parsed: Vec<_> = files.iter().filter_map(|f| a.read_session(f, Content::Index).unwrap()).collect();
    // Discovery and reading never wrote to the main database file.
    assert_eq!(fs::read(&db).unwrap(), before, "opencode.db is untouched");
    c.execute_batch("COMMIT;").unwrap();
    assert_eq!(parsed.len(), 2);
    let s = &parsed.iter().find(|p| p.session.native_id == "ses_aaa111").unwrap().session;
    assert_eq!(s.agent, oid());
    assert_eq!(s.title.as_deref(), Some("Title of ses_aaa111"));
    assert_eq!((s.provider.as_deref(), s.model.as_deref()), (Some("openai"), Some("gpt-y")), "last explicit pair, as recorded");
    assert_eq!(s.message_count, 2, "corrupt message data and part-less messages do not count");
    assert!(s.working_directory.as_ref().unwrap().ends_with("proj-oc"));
    assert!(
        !s.working_directory.as_ref().unwrap().to_string_lossy().contains('/') || !cfg!(windows),
        "stored forward slashes become native paths"
    );
    let b = &parsed.iter().find(|p| p.session.native_id == "ses_bbb222").unwrap().session;
    assert_eq!((b.provider.as_deref(), b.model.as_deref()), (None, None), "a model without a provider stays unknown; nothing is inferred");
}

#[test]
fn opencode_storage_problems_degrade_to_nothing_with_an_explanation() {
    // No database at all.
    let e = env_with("");
    let a = opencode_adapter(&e);
    assert!(a.discover_sessions().is_empty());
    // A database from an unsupported layout.
    fs::create_dir_all(e.root.join("opencode")).unwrap();
    let c = Connection::open(e.root.join("opencode/opencode.db")).unwrap();
    c.execute_batch("CREATE TABLE session(id TEXT PRIMARY KEY, name TEXT); CREATE TABLE message(id TEXT); CREATE TABLE part(id TEXT);")
        .unwrap();
    drop(c);
    assert!(a.discover_sessions().is_empty());
    assert!(a.validate_capabilities().iter().any(|m| m.contains("unsupported OpenCode database")), "{:?}", a.validate_capabilities());
    // Not a database at all.
    fs::write(e.root.join("opencode/opencode.db"), b"this is not sqlite").unwrap();
    assert!(a.discover_sessions().is_empty());
}

#[test]
fn history_search_preview_and_incremental_sync_work_through_the_shared_index() {
    let e = env_with("");
    let (pa, _pb) = (project(&e, "proj-a"), project(&e, "proj-b"));
    gemini_session(&e, "proj-a", &pa, ID_A, &[U1, G1]);
    let c = opencode_fixture(&e);
    let adapters = vec![gemini_adapter(&e), opencode_adapter(&e)];
    let mut store = Store::open_at(&e.root.join("d/index.db"), &e.root.join("d/user.db")).unwrap();
    let st = agentterm::indexer::refresh(&mut store, &adapters, &e.cfg).unwrap();
    assert_eq!((st.indexed, st.errors.len()), (3, 0), "{st:?}");
    fn q(store: &Store, text: &str, agent: Option<AgentId>) -> Vec<agentterm::domain::Session> {
        store.query(&Filter { text: text.into(), agent, limit: 50, ..Default::default() }).unwrap()
    }
    assert_eq!(q(&store, "wombat", None).len(), 1, "assistant text is searchable");
    assert_eq!(q(&store, "kiwi", None)[0].agent, oid());
    assert_eq!(q(&store, "kiwi", Some(gid())).len(), 0, "agent filter isolates agents");
    assert_eq!(q(&store, "", Some(oid())).len(), 2);
    assert!(q(&store, "subagent text", None).is_empty() && q(&store, "archived text", None).is_empty());
    // Provider and model survive the index round trip.
    let kiwi = &q(&store, "kiwi", None)[0];
    assert_eq!((kiwi.provider.as_deref(), kiwi.model.as_deref()), (Some("openai"), Some("gpt-y")));
    // Preview reads the conversation tail through the adapter.
    let tail = adapters[1].read_conversation(kiwi, 5).unwrap();
    assert_eq!(tail.len(), 2);
    assert!(tail[1].text.contains("bounded kiwi cache"));
    let gs = &q(&store, "wombat", None)[0];
    assert_eq!(adapters[0].read_conversation(gs, 5).unwrap().len(), 2);
    // Incremental sync: only the session that changed is re-read.
    let st = agentterm::indexer::refresh(&mut store, &adapters, &e.cfg).unwrap();
    assert_eq!((st.indexed, st.unchanged), (0, 3));
    oc_msg(&c, "ses_aaa111", "msg_5", 9, "{\"role\":\"user\"}", Some("one more kiwi question"));
    c.execute("UPDATE session SET time_updated = ?1 WHERE id = 'ses_aaa111'", [NOW_MS + 60_000]).unwrap();
    let st = agentterm::indexer::refresh(&mut store, &adapters, &e.cfg).unwrap();
    assert_eq!((st.indexed, st.unchanged), (1, 2), "{st:?}");
    assert_eq!(q(&store, "one more kiwi", None).len(), 1);
    // Live path indexing (Gemini): a new message appended to the file is picked up without a scan.
    let p = gemini_session(&e, "proj-a", &pa, ID_A, &[U1, G1, "{\"id\":\"m7\",\"type\":\"user\",\"content\":\"appended platypus note\"}"]);
    let st = agentterm::indexer::refresh_paths(&mut store, &adapters, &e.cfg, &[p]).unwrap();
    assert_eq!(st.indexed, 1);
    assert_eq!(q(&store, "platypus", None).len(), 1);
    // Existing Codex/Claude regressions are covered by the shared suites; here the new agents never mix with them.
    assert!(q(&store, "", Some(AgentId::CODEX)).is_empty());
}

struct Gone;
impl ProcessProbe for Gone {
    fn probe(&self, _pid: u32) -> Probe {
        Probe::Gone
    }
}
struct Idle;
impl ProcessLister for Idle {
    fn exe_names(&self) -> Option<Vec<String>> {
        Some(vec![])
    }
}

#[test]
fn deletion_is_refused_for_the_new_agents_and_nothing_is_touched() {
    let e = env_with("");
    let pa = project(&e, "proj-a");
    let file = gemini_session(&e, "proj-a", &pa, ID_A, &[U1, G1]);
    let _c = opencode_fixture(&e);
    let adapters = vec![gemini_adapter(&e), opencode_adapter(&e)];
    let mut store = Store::open_at(&e.root.join("d/index.db"), &e.root.join("d/user.db")).unwrap();
    agentterm::indexer::refresh(&mut store, &adapters, &e.cfg).unwrap();
    let g = Guards { registry: None, probe: &Gone, lister: &Idle, agents_closed: true };
    for agent in [gid(), oid()] {
        let p = build_plan(&store, &adapters, &g, Scope::Agent { agent, profile: None }, Mode::Quarantine, now_secs()).unwrap();
        assert_eq!(p.deletable_count(), 0);
        assert!(p.items.iter().all(|i| matches!(i.block, Some(Block::UnsupportedAgent))));
    }
    assert!(file.is_file());
}

fn click(app: &mut agentterm::tui::app::App, x: u16, y: u16) {
    app.on_mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: x, row: y, modifiers: KeyModifiers::NONE });
}

#[test]
fn unified_history_agents_view_and_filter_chips_expose_the_new_agents() {
    use agentterm::tui::app::{Action, Dialog, Hit, View};
    let (t, mut app, rx) = setup_rx(|_| {});
    let e = Env { _t: tempfile::tempdir().unwrap(), root: t.path().to_path_buf(), cfg: Config::default() };
    let e = Env {
        cfg: Config::parse(&format!(
            "[agents.gemini]\nhome = '{}'\n[agents.opencode]\nhome = '{}'\n",
            e.root.join("gemini").display(),
            e.root.join("opencode").display()
        ))
        .unwrap(),
        ..e
    };
    let pa = project(&e, "proj-a");
    gemini_session(&e, "proj-a", &pa, ID_A, &[U1, G1]);
    let _c = opencode_fixture(&e);
    app.adapters.push(gemini_adapter(&e));
    app.adapters.push(opencode_adapter(&e));
    agentterm::indexer::refresh(&mut app.store, &app.adapters, &app.cfg).unwrap();
    app.discovery_env = Some(agentterm::discovery::SearchEnv { path: Some(e.root.join("bin").into_os_string()), appdata: None });
    app.set_view(View::Unified);
    let s = render(&mut app, 160, 35);
    assert!(s.contains("Gemini CLI") && s.contains("OpenCode"), "chips come from the registry\n{s}");
    // Mixed list shows all agents; tags are generated, not hard-coded.
    app.search = "kiwi".into();
    app.reload();
    assert!(render(&mut app, 160, 35).contains("OP "), "row tags are generated for any agent");
    app.search.clear();
    app.reload();
    let (r, _) = app.hits.iter().find(|(_, h)| *h == Hit::AgentChip(oid())).copied().unwrap();
    click(&mut app, r.x + 2, r.y);
    assert_eq!((app.view, app.agent_filter), (View::Unified, Some(oid())));
    assert!(app.panes[0].rows.iter().all(|s| s.agent == oid()) && app.panes[0].rows.len() == 2);
    let s = render(&mut app, 160, 35);
    assert!(s.contains("OPENCODE (2)"), "{s}");
    assert!(s.contains("Provider") && s.contains("openai") && s.contains("gpt-y"), "details show provider and model as recorded\n{s}");
    // Other chips reset the filter.
    app.on_key(key(KeyCode::Char('4')));
    assert_eq!(app.agent_filter, None);
    // The Agents view History action opens the filtered unified history for a functional adapter.
    app.set_view(View::Agents);
    pump(&mut app, &rx, |a| !a.discovering);
    let gi = app.agents.iter().position(|r| r.id == gid()).unwrap();
    assert!(app.agents[gi].functional && app.agents[gi].capabilities.contains(&Capability::ResumeSession));
    assert!(!app.agents[gi].capabilities.contains(&Capability::DeleteSession));
    app.aux_sel = gi;
    app.on_key(key(KeyCode::Char('h')));
    assert_eq!((app.view, app.agent_filter), (View::Unified, Some(gid())));
    assert_eq!(app.panes[0].rows.len(), 1);
    // Details dialog and preview work; New session opens the regular dialog (not started here).
    app.set_view(View::Agents);
    app.aux_sel = gi;
    app.on_key(key(KeyCode::Enter));
    assert!(matches!(&app.dialog, Some(Dialog::Info { text, .. }) if text.contains("functional") && text.contains("resume")));
    app.on_key(key(KeyCode::Esc));
    let _ = render(&mut app, 140, 35);
    let (r, _) = app.hits.iter().find(|(_, h)| *h == Hit::Action(Action::AgentNew)).copied().unwrap();
    click(&mut app, r.x + 1, r.y);
    assert!(matches!(&app.dialog, Some(Dialog::NewSession { agent, .. }) if *agent == gid()));
    app.on_key(key(KeyCode::Esc));
    // Existing Codex/Claude history is unchanged.
    app.set_view(View::Codex);
    assert!(render(&mut app, 140, 35).contains("CODEX (30)"));
}

const LEGACY_INDEX_V1: &str = "
CREATE TABLE sessions(
  internal_id TEXT PRIMARY KEY, agent TEXT NOT NULL, native_id TEXT NOT NULL, profile_id TEXT,
  title TEXT, project_name TEXT, working_directory TEXT, source_path TEXT NOT NULL UNIQUE,
  created_at INTEGER, updated_at INTEGER NOT NULL, message_count INTEGER NOT NULL DEFAULT 0,
  archived INTEGER NOT NULL DEFAULT 0, file_size INTEGER NOT NULL, file_mtime_ns TEXT NOT NULL,
  content_indexed INTEGER NOT NULL DEFAULT 0);
CREATE INDEX idx_sessions_updated ON sessions(updated_at DESC);
CREATE INDEX idx_sessions_agent ON sessions(agent, updated_at DESC);
CREATE INDEX idx_sessions_dir ON sessions(working_directory);
CREATE VIRTUAL TABLE messages_fts USING fts5(session_id UNINDEXED, role UNINDEXED, text, tokenize='unicode61 remove_diacritics 2');
PRAGMA user_version = 1;
INSERT INTO sessions(internal_id, agent, native_id, source_path, updated_at, file_size, file_mtime_ns) VALUES('codex:x:1','codex','1','C:/x/1.jsonl',5,1,'1');
";

#[test]
fn a_v1_index_upgrades_in_place_keeping_every_row_and_unknown_provider() {
    let t = tempfile::tempdir().unwrap();
    let (index, user) = (t.path().join("i.db"), t.path().join("u.db"));
    Connection::open(&index).unwrap().execute_batch(LEGACY_INDEX_V1).unwrap();
    let store = Store::open_at(&index, &user).unwrap();
    let rows = store.query(&Filter { limit: 10, ..Default::default() }).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].agent, rows[0].provider.clone(), rows[0].model.clone()), (AgentId::CODEX, None, None));
    drop(store);
    let v: i64 = Connection::open(&index).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(v, 2);
    // Reopening an upgraded index is a no-op.
    assert_eq!(Store::open_at(&index, &user).unwrap().query(&Filter { limit: 10, ..Default::default() }).unwrap().len(), 1);
}

#[test]
fn a_failed_upgrade_rolls_back_and_the_rebuildable_index_is_set_aside_not_deleted() {
    let t = tempfile::tempdir().unwrap();
    let (index, user) = (t.path().join("i.db"), t.path().join("u.db"));
    // Simulate a half-migrated file: the column exists but the version still says 1, so the ALTER fails.
    Connection::open(&index).unwrap().execute_batch(&format!("{LEGACY_INDEX_V1} ALTER TABLE sessions ADD COLUMN provider TEXT;")).unwrap();
    let store = Store::open_at(&index, &user).unwrap();
    assert!(store.query(&Filter { limit: 10, ..Default::default() }).unwrap().is_empty(), "a fresh index is rebuilt from the histories");
    let kept: Vec<_> = fs::read_dir(t.path()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains("corrupt")).collect();
    assert_eq!(kept.len(), 1, "the old index file is quarantined, never silently discarded");
    let old = Connection::open(kept[0].path()).unwrap();
    let n: i64 = old.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1, "its data is intact");
}

#[test]
fn gemini_update_records_are_applied_like_upstream_and_unknown_ones_mark_the_session_incomplete() {
    let e = env_with("");
    let p = project(&e, "mut");
    let a = gemini_adapter(&e);
    let read = |id: &str, lines: &[&str]| {
        let f = gemini_session(&e, "mut", &p, id, lines);
        let file = a.discover_sessions().into_iter().find(|x| x.path == f).unwrap();
        a.read_session(&file, Content::Index).unwrap().map(|p| (p.session, p.messages))
    };
    let u = |id: &str, t: &str| format!("{{\"id\":\"{id}\",\"type\":\"user\",\"content\":\"{t}\"}}");
    let g = |id: &str, t: &str| format!("{{\"id\":\"{id}\",\"type\":\"gemini\",\"content\":\"{t}\",\"model\":\"m1\"}}");
    // $rewindTo drops the named message and everything after it.
    let (s, m) =
        read("11111111-0000-4000-8000-00000000000a", &[&u("a", "first"), &g("b", "second"), &u("c", "third"), "{\"$rewindTo\":\"b\"}"])
            .unwrap();
    assert_eq!((s.message_count, m.len(), m[0].text.as_str()), (1, 1, "first"));
    // An unknown rewind id clears everything (upstream behavior): nothing readable remains.
    assert!(read("22222222-0000-4000-8000-00000000000b", &[&u("a", "x"), "{\"$rewindTo\":\"zzz\"}"]).is_none());
    // $patch replaces content by id, removeIds deletes, orderIds reorders.
    let (_, m) = read(
        "33333333-0000-4000-8000-00000000000c",
        &[
            &u("a", "old"),
            &g("b", "keep"),
            &u("c", "drop"),
            "{\"$patch\":{\"id\":\"a\",\"content\":\"new text\"}}",
            "{\"$patch\":{\"removeIds\":[\"c\"],\"orderIds\":[\"b\",\"a\"]}}",
        ],
    )
    .unwrap();
    assert_eq!(m.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), ["keep", "new text"]);
    // Regression (0.5.5): orderIds moves the NAMED messages to the end (v0.73.0 loader); unnamed ones stay first.
    let (_, m) = read(
        "66666666-0000-4000-8000-00000000000f",
        &[&u("a", "one"), &g("b", "two"), &u("c", "three"), "{\"$patch\":{\"orderIds\":[\"a\"]}}"],
    )
    .unwrap();
    assert_eq!(m.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), ["two", "three", "one"]);
    // A message re-recorded under the same id replaces the earlier one.
    let (s, _) = read("44444444-0000-4000-8000-00000000000d", &[&u("a", "v1"), &u("a", "v2")]).unwrap();
    assert_eq!((s.message_count, s.title.as_deref()), (1, Some("v2")));
    // An update kind this adapter does not know: listed as incomplete, never searchable.
    let (s, m) = read("55555555-0000-4000-8000-00000000000e", &[&u("a", "hello"), "{\"$futureKind\":{\"x\":1}}"]).unwrap();
    assert!(s.title.as_deref().unwrap().starts_with("(incomplete)"), "{:?}", s.title);
    assert!(m.is_empty());
}
