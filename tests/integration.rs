//! End-to-end tests against synthetic Codex/Claude histories in temp directories.
use agentterm::agents::claude::ClaudeAdapter;
use agentterm::agents::codex::CodexAdapter;
use agentterm::agents::{AgentAdapter, Content, ResumeRequest};
use agentterm::config::Config;
use agentterm::domain::{AgentId, Profile, ResumeIssue};
use agentterm::indexer::refresh;
use agentterm::storage::{Filter, Store};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

struct Env {
    _tmp: TempDir,
    root: PathBuf,
    codex_home: PathBuf,
    claude_home: PathBuf,
    cfg: Config,
}

fn env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let (codex_home, claude_home) = (root.join("codex"), root.join("claude"));
    fs::create_dir_all(codex_home.join("sessions/2026/12/01")).unwrap();
    fs::create_dir_all(&claude_home).unwrap();
    let fake_exe = |n: &str| {
        let p = root.join(n);
        fs::write(&p, b"stub").unwrap();
        p
    };
    let mut cfg = Config::default();
    cfg.agents.codex.home = Some(codex_home.clone());
    cfg.agents.claude.home = Some(claude_home.clone());
    cfg.agents.codex.executable = Some(fake_exe("codex-stub.exe"));
    cfg.agents.claude.executable = Some(fake_exe("claude-stub.exe"));
    Env { _tmp: tmp, root, codex_home, claude_home, cfg }
}

fn adapters(e: &Env, swap: Vec<Profile>) -> Vec<Box<dyn AgentAdapter>> {
    vec![Box::new(CodexAdapter::new(&e.cfg)), Box::new(ClaudeAdapter::new(&e.cfg).with_swap_profiles(swap))]
}

fn codex_file(e: &Env, id: &str, cwd: &Path, user: &str, assistant: &str) -> PathBuf {
    let p = e.codex_home.join(format!("sessions/2026/12/01/rollout-2026-12-01T10-00-00-{id}.jsonl"));
    let cwd = cwd.to_string_lossy().replace('\\', "\\\\");
    let body = format!(
        concat!(
            "{{\"type\":\"session_meta\",\"timestamp\":\"2026-12-01T10:00:00Z\",\"payload\":{{\"id\":\"{id}\",\"cwd\":\"{cwd}\",\"timestamp\":\"2026-12-01T10:00:00Z\",\"source\":\"cli\",\"future_field\":{{\"x\":1}}}}}}\n",
            "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"developer\",\"content\":[{{\"type\":\"input_text\",\"text\":\"secret system prompt\"}}]}}}}\n",
            "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"<environment_context>cwd</environment_context>\"}}]}}}}\n",
            "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"{user}\"}}]}}}}\n",
            "this line is not json\n",
            "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":\"{assistant}\"}}]}}}}\n",
            "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"assi"
        ),
        id = id,
        cwd = cwd,
        user = user,
        assistant = assistant
    );
    fs::write(&p, body).unwrap();
    p
}

fn claude_file(e: &Env, project_dir: &str, id: &str, cwd: &Path, user: &str, assistant: &str, org: Option<&str>) -> PathBuf {
    let dir = e.claude_home.join("projects").join(project_dir);
    fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("{id}.jsonl"));
    let cwd = cwd.to_string_lossy().replace('\\', "\\\\");
    let owner =
        org.map(|o| format!("{{\"type\":\"session-owner\",\"organizationUuid\":\"{o}\",\"sessionId\":\"{id}\"}}\n")).unwrap_or_default();
    let body = format!(
        concat!(
            "{owner}",
            "{{\"type\":\"user\",\"cwd\":\"{cwd}\",\"timestamp\":\"2026-12-02T09:00:00Z\",\"isSidechain\":false,\"message\":{{\"role\":\"user\",\"content\":\"{user}\"}}}}\n",
            "{{\"type\":\"assistant\",\"cwd\":\"{cwd}\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"thinking\",\"thinking\":\"hidden reasoning zebra\"}},{{\"type\":\"text\",\"text\":\"{assistant}\"}},{{\"type\":\"tool_use\",\"name\":\"x\"}}]}}}}\n",
            "{{\"type\":\"user\",\"cwd\":\"{cwd}\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"tool_result\",\"content\":\"tool output marmot\"}}]}}}}\n",
            "{{\"type\":\"user\",\"isSidechain\":true,\"message\":{{\"role\":\"user\",\"content\":\"sidechain text\"}}}}\n",
            "{{\"type\":\"ai-title\",\"aiTitle\":\"Generated Title\",\"sessionId\":\"{id}\"}}\n",
            "{{\"type\":\"unknown-future-record\",\"x\":1}}\n"
        ),
        owner = owner,
        cwd = cwd,
        user = user,
        assistant = assistant,
        id = id
    );
    fs::write(&p, body).unwrap();
    p
}

const CX1: &str = "11111111-1111-4111-8111-111111111111";
const CL1: &str = "22222222-2222-4222-8222-222222222222";

fn open(e: &Env) -> Store {
    Store::open_at(&e.root.join("data/index.db"), &e.root.join("data/user.db")).unwrap()
}

fn all(store: &Store, text: &str) -> Vec<agentterm::domain::Session> {
    store.query(&Filter { text: text.into(), limit: 100, ..Default::default() }).unwrap()
}

#[test]
fn discovers_both_agents_and_normalizes_metadata() {
    let e = env();
    let proj = e.root.join("My Proj ünï;&");
    fs::create_dir_all(&proj).unwrap();
    codex_file(&e, CX1, &proj, "Fix the parser please", "Parser fixed");
    claude_file(&e, "enc-1", CL1, &proj, "Add a feature", "Feature added", None);
    // Subagent transcript, empty file and non-jsonl must be ignored/tolerated.
    let sub = e.claude_home.join("projects/enc-1").join(CL1).join("subagents");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("agent-1.jsonl"), "{\"type\":\"user\"}\n").unwrap();
    fs::write(e.claude_home.join("projects/enc-1/empty.jsonl"), "").unwrap();
    fs::write(e.claude_home.join("projects/enc-1/notes.txt"), "x").unwrap();

    let mut store = open(&e);
    let stats = refresh(&mut store, &adapters(&e, vec![]), &e.cfg).unwrap();
    assert!(stats.errors.is_empty(), "{:?}", stats.errors);
    let rows = all(&store, "");
    let codex = rows.iter().find(|s| s.agent == AgentId::CODEX && s.native_id == CX1).unwrap();
    assert_eq!(codex.title.as_deref(), Some("Fix the parser please"));
    assert_eq!(codex.message_count, 2, "developer/injected/partial records are not counted");
    assert_eq!(codex.working_directory.as_deref(), Some(proj.as_path()));
    assert_eq!(codex.project_name.as_deref(), Some("My Proj ünï;&"));
    assert!(codex.created_at.is_some());
    let claude = rows.iter().find(|s| s.agent == AgentId::CLAUDE && s.native_id == CL1).unwrap();
    assert_eq!(claude.title.as_deref(), Some("Generated Title"));
    assert_eq!(claude.message_count, 2, "tool results and sidechains are not messages");
    assert_eq!(claude.profile_id.as_deref(), Some("claude_default"));
    assert!(rows.iter().all(|s| s.native_id != "empty" && s.native_id != "agent-1"));
    assert_ne!(codex.internal_id, claude.internal_id);
}

#[test]
fn incremental_indexing_and_duplicates() {
    let e = env();
    let proj = e.root.clone();
    let f = codex_file(&e, CX1, &proj, "first prompt", "first answer");
    claude_file(&e, "enc-a", CL1, &proj, "claude prompt", "claude answer", None);
    let mut store = open(&e);
    let a = adapters(&e, vec![]);
    let s1 = refresh(&mut store, &a, &e.cfg).unwrap();
    assert_eq!(s1.indexed, 2);
    let s2 = refresh(&mut store, &a, &e.cfg).unwrap();
    assert_eq!((s2.indexed, s2.unchanged), (0, 2));

    // Concurrent append between refreshes is picked up.
    let mut text = fs::read_to_string(&f).unwrap();
    text.push_str("\n{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"appended walrus\"}]}}\n");
    fs::write(&f, text).unwrap();
    let s3 = refresh(&mut store, &a, &e.cfg).unwrap();
    assert_eq!(s3.indexed, 1);
    assert_eq!(all(&store, "walrus").len(), 1);

    // The same Claude session copied into another project dir must not duplicate.
    let src = e.claude_home.join(format!("projects/enc-a/{CL1}.jsonl"));
    fs::create_dir_all(e.claude_home.join("projects/enc-b")).unwrap();
    fs::copy(&src, e.claude_home.join(format!("projects/enc-b/{CL1}.jsonl"))).unwrap();
    refresh(&mut store, &a, &e.cfg).unwrap();
    refresh(&mut store, &a, &e.cfg).unwrap();
    assert_eq!(all(&store, "").iter().filter(|s| s.native_id == CL1).count(), 1);

    // Deleting a source file removes it from the index.
    fs::remove_file(&f).unwrap();
    let s4 = refresh(&mut store, &a, &e.cfg).unwrap();
    assert_eq!(s4.removed, 1);
    assert!(all(&store, "").iter().all(|s| s.native_id != CX1));
}

#[test]
fn full_text_search_scopes_and_safety() {
    let e = env();
    codex_file(&e, CX1, &e.root, "tell me about pineapples", "Pineapples are tropical fruit");
    claude_file(&e, "enc", CL1, &e.root, "explain kubernetes", "Kubernetes orchestrates containers", None);
    let mut store = open(&e);
    refresh(&mut store, &adapters(&e, vec![]), &e.cfg).unwrap();

    assert_eq!(all(&store, "pineapple")[0].agent, AgentId::CODEX);
    assert_eq!(all(&store, "orchestr").len(), 1, "prefix match in assistant text");
    assert_eq!(all(&store, "kubernetes containers").len(), 1, "all tokens must match");
    assert!(all(&store, "zebra").is_empty(), "hidden reasoning is not indexed");
    assert!(all(&store, "marmot").is_empty(), "tool output is not indexed");
    assert!(all(&store, "secret system").is_empty(), "developer prompts are not indexed");
    assert_eq!(all(&store, &CL1[..8]).len(), 1, "search by session id");
    assert_eq!(all(&store, "2026-12").len(), 2, "search by date");
    for hostile in ["\"", "a OR", "*", "NEAR(", "'; DROP TABLE sessions;--", "%", "_", "\\", "col:x -y", "\u{1b}[31m"] {
        let _ = all(&store, hostile); // must not error or panic
    }
    assert_eq!(all(&store, "%").len(), 0, "LIKE wildcards are escaped");
    assert_eq!(all(&store, "").len(), 2, "table intact");
    let only_claude = store.query(&Filter { agent: Some(AgentId::CLAUDE), limit: 10, ..Default::default() }).unwrap();
    assert_eq!(only_claude.len(), 1);
}

#[test]
fn favorites_and_aliases_survive_index_rebuild() {
    let e = env();
    codex_file(&e, CX1, &e.root, "hello world", "hi");
    let a = adapters(&e, vec![]);
    let id = {
        let mut store = open(&e);
        refresh(&mut store, &a, &e.cfg).unwrap();
        let s = all(&store, "")[0].clone();
        store.set_favorite(&s.internal_id, true).unwrap();
        store.set_alias(&s.internal_id, "  My\x1b alias  ").unwrap();
        s.internal_id
    };
    // Rebuild: drop the whole index database, keep user metadata.
    for entry in fs::read_dir(e.root.join("data")).unwrap().flatten() {
        if entry.file_name().to_string_lossy().starts_with("index.db") {
            fs::remove_file(entry.path()).unwrap();
        }
    }
    let mut store = open(&e);
    assert!(all(&store, "").is_empty());
    refresh(&mut store, &a, &e.cfg).unwrap();
    let s = &all(&store, "")[0];
    assert_eq!(s.internal_id, id);
    assert!(s.favorite);
    assert_eq!(s.alias.as_deref(), Some("My alias"));
    assert_eq!(all(&store, "My alias").len(), 1, "alias is searchable");
    assert_eq!(store.query(&Filter { favorites_only: true, limit: 10, ..Default::default() }).unwrap().len(), 1);
    store.set_alias(&id, "").unwrap();
    assert!(all(&store, "")[0].alias.is_none());
}

#[test]
fn metadata_only_and_clear_content() {
    let mut e = env();
    codex_file(&e, CX1, &e.root, "alpha beta", "gamma delta");
    let a = adapters(&e, vec![]);
    let mut store = open(&e);
    e.cfg.metadata_only = true;
    refresh(&mut store, &a, &e.cfg).unwrap();
    assert_eq!(store.indexed_message_count().unwrap(), 0);
    assert_eq!(all(&store, "alpha").len(), 1, "title still searchable");
    assert!(all(&store, "gamma").is_empty());
    e.cfg.metadata_only = false;
    let s = refresh(&mut store, &a, &e.cfg).unwrap();
    assert_eq!(s.indexed, 1, "switching to content mode re-indexes");
    assert_eq!(all(&store, "gamma").len(), 1);
    store.clear_content().unwrap();
    assert_eq!(store.indexed_message_count().unwrap(), 0);
    assert_eq!(all(&store, "").len(), 1, "sessions are kept");
}

#[test]
fn corrupt_database_is_quarantined_and_rebuilt() {
    let e = env();
    codex_file(&e, CX1, &e.root, "recoverable", "yes");
    fs::create_dir_all(e.root.join("data")).unwrap();
    fs::write(e.root.join("data/index.db"), vec![0x42u8; 5000]).unwrap();
    let mut store = open(&e);
    refresh(&mut store, &adapters(&e, vec![]), &e.cfg).unwrap();
    assert_eq!(all(&store, "recoverable").len(), 1);
    let quarantined = fs::read_dir(e.root.join("data")).unwrap().flatten().any(|f| f.file_name().to_string_lossy().contains("corrupt"));
    assert!(quarantined);
}

#[test]
fn missing_directory_blocks_silent_launch() {
    let e = env();
    let gone = e.root.join("deleted-project");
    codex_file(&e, CX1, &gone, "orphan", "x");
    let mut store = open(&e);
    let a = adapters(&e, vec![]);
    refresh(&mut store, &a, &e.cfg).unwrap();
    let s = all(&store, "")[0].clone();
    assert_eq!(s.working_directory.as_deref(), Some(gone.as_path()), "original metadata preserved");
    assert_eq!(a[0].resume_issue(&s, &[]), Some(ResumeIssue::MissingDirectory(gone.clone())));
    let err =
        a[0].create_resume_launch_spec(&ResumeRequest { native_id: s.native_id.clone(), profile: None, cwd: Some(gone) }).unwrap_err();
    assert!(err.to_string().contains("does not exist"));
}

#[test]
fn launch_specs_are_structured_and_injection_safe() {
    let e = env();
    let dir = e.root.join("dir with spaces & ünï");
    fs::create_dir_all(&dir).unwrap();
    let a = adapters(&e, vec![]);
    let codex = a[0].create_resume_launch_spec(&ResumeRequest { native_id: CX1.into(), profile: None, cwd: Some(dir.clone()) }).unwrap();
    assert_eq!(codex.args, ["resume", CX1]);
    assert_eq!(codex.cwd.as_deref(), Some(dir.as_path()));
    let claude = a[1].create_resume_launch_spec(&ResumeRequest { native_id: CL1.into(), profile: None, cwd: Some(dir.clone()) }).unwrap();
    assert_eq!(claude.args, ["--resume", CL1]);
    for bad in ["--dangerously-skip-permissions", "-x", "a b", "a;b", "a&b", "$(calc)", "a\"b", "", "../x"] {
        for ad in &a {
            assert!(
                ad.create_resume_launch_spec(&ResumeRequest { native_id: bad.into(), profile: None, cwd: Some(dir.clone()) }).is_err(),
                "{bad:?} must be rejected"
            );
        }
    }
    let new = a[0].create_new_session_launch_spec(&dir, None).unwrap();
    assert!(new.args.is_empty());
}

#[test]
fn claude_profile_attribution_and_mismatch() {
    let e = env();
    let swap = agentterm::profiles::parse_swap_sequence(
        r#"{"activeAccountNumber":1,"accounts":{"1":{"organizationUuid":"org-work","alias":"work"},"2":{"organizationUuid":"org-me","alias":"me"}}}"#,
    );
    claude_file(&e, "p", CL1, &e.root, "mine", "ok", Some("org-me"));
    claude_file(&e, "p", "33333333-3333-4333-8333-333333333333", &e.root, "work", "ok", Some("org-work"));
    claude_file(&e, "p", "44444444-4444-4444-8444-444444444444", &e.root, "unknown owner", "ok", None);
    let a = adapters(&e, swap.clone());
    let mut store = open(&e);
    refresh(&mut store, &a, &e.cfg).unwrap();
    let rows = all(&store, "");
    let by = |id: &str| rows.iter().find(|s| s.native_id.starts_with(id)).unwrap().clone();
    assert_eq!(by("2222").profile_id.as_deref(), Some("claude_swap_me"));
    assert_eq!(by("3333").profile_id.as_deref(), Some("claude_swap_work"));
    assert_eq!(by("4444").profile_id, None, "unknown ownership is not guessed");
    let profiles = a[1].discover_profiles();
    assert!(a[1].resume_issue(&by("3333"), &profiles).is_none(), "active account owns it");
    assert!(matches!(a[1].resume_issue(&by("2222"), &profiles), Some(ResumeIssue::ProfileMismatch { .. })));
    assert!(
        matches!(a[1].resume_issue(&by("4444"), &profiles), Some(ResumeIssue::UnknownOwnership { .. })),
        "unrecorded ownership is an uncertain attribution the user must resolve, not a confirmed mismatch"
    );
}

#[test]
fn archived_codex_sessions_and_isolated_roots() {
    let e = env();
    fs::create_dir_all(e.codex_home.join("archived_sessions")).unwrap();
    let p = codex_file(&e, CX1, &e.root, "archived one", "a");
    let dest = e.codex_home.join("archived_sessions").join(p.file_name().unwrap());
    fs::rename(&p, dest).unwrap();
    let mut store = open(&e);
    refresh(&mut store, &adapters(&e, vec![]), &e.cfg).unwrap();
    let s = &all(&store, "")[0];
    assert!(s.archived);
    assert_eq!(
        adapters(&e, vec![])[0].resume_issue(s, &[]),
        Some(ResumeIssue::ArchivedSession),
        "archived sessions are never resumed silently"
    );
    // A different config home must not see these sessions.
    let other = env();
    let mut store2 = open(&other);
    refresh(&mut store2, &adapters(&other, vec![]), &other.cfg).unwrap();
    assert!(all(&store2, "").is_empty());
}

#[test]
fn codex_subagent_threads_are_not_primary() {
    let e = env();
    let p = e.codex_home.join("sessions/2026/12/01/rollout-sub-55555555-5555-4555-8555-555555555555.jsonl");
    fs::write(&p, "{\"type\":\"session_meta\",\"payload\":{\"id\":\"55555555-5555-4555-8555-555555555555\",\"cwd\":\"C:\\\\x\",\"source\":{\"subagent\":{\"thread_spawn\":{}}}}}\n").unwrap();
    let mut store = open(&e);
    let s = refresh(&mut store, &adapters(&e, vec![]), &e.cfg).unwrap();
    assert_eq!(s.skipped_auxiliary, 1);
    assert!(all(&store, "").is_empty());
}

#[test]
fn large_session_file_is_streamed() {
    let e = env();
    let dir = e.claude_home.join("projects/big");
    fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("{CL1}.jsonl"));
    let mut body = String::new();
    for i in 0..20_000 {
        body.push_str(&format!(
            "{{\"type\":\"user\",\"cwd\":\"C:\\\\big\",\"message\":{{\"role\":\"user\",\"content\":\"message number {i} {}\"}}}}\n",
            "lorem ipsum ".repeat(20)
        ));
    }
    // One enormous line (>1 MiB) must be skipped without breaking the rest.
    body.push_str(&format!("{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":\"{}\"}}}}\n", "z".repeat(2 << 20)));
    fs::write(&p, &body).unwrap();
    let a = adapters(&e, vec![]);
    let start = std::time::Instant::now();
    let parsed =
        a[1].read_session(&agentterm::agents::make_file(p.clone(), &a[1].storage_roots()[0]).unwrap(), Content::Tail(5)).unwrap().unwrap();
    assert_eq!(parsed.session.message_count, 20_000);
    assert_eq!(parsed.messages.len(), 5, "tail is bounded");
    assert!(parsed.messages[4].text.contains("19999"));
    assert!(start.elapsed().as_secs() < 20);
}

#[test]
fn read_conversation_is_sanitized_and_bounded() {
    let e = env();
    codex_file(&e, CX1, &e.root, "hi \x1b[2J there", "ok");
    // JSON-escaped ESC inside the text.
    let p = e.codex_home.join(format!("sessions/2026/12/01/rollout-2026-12-01T10-00-00-{CX1}.jsonl"));
    let t = fs::read_to_string(&p).unwrap().replace("hi \x1b[2J there", "hi \\u001b[2J \\u202e there");
    fs::write(&p, t).unwrap();
    let mut store = open(&e);
    let a = adapters(&e, vec![]);
    refresh(&mut store, &a, &e.cfg).unwrap();
    let s = all(&store, "")[0].clone();
    let msgs = a[0].read_conversation(&s, 10).unwrap();
    assert_eq!(msgs.len(), 2);
    assert!(!msgs[0].text.contains('\u{1b}') && !msgs[0].text.contains('\u{202e}'), "{:?}", msgs[0].text);
    assert!(!s.title.as_deref().unwrap().contains('\u{1b}'));
}
