//! v0.6.0: declarative custom integrations. Stand-in executables and synthetic histories only.
use agentterm::agents::{AgentAdapter, Capability, Content, ResumeRequest, build_adapters, require_capability};
use agentterm::config::Config;
use agentterm::domain::AgentId;
use agentterm::manifest;
use std::path::{Path, PathBuf};

struct Env {
    _t: tempfile::TempDir,
    cfg: Config,
    dir: PathBuf,
    exe: PathBuf,
    work: PathBuf,
    hist: PathBuf,
}

fn env(extra: &str, with_history: bool) -> Env {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("integrations");
    let work = t.path().join("work dir");
    let hist = t.path().join("hist");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&hist).unwrap();
    let exe = t.path().join("fakecli.exe");
    std::fs::write(&exe, "").unwrap(); // harmless stand-in: never executed by these tests
    let history = if with_history {
        format!(
            "[history]\nformat = \"jsonl\"\nroots = [{:?}]\nid = \"/session\"\ncwd = \"/cwd\"\ntitle = \"/name\"\ncreated = \"/at\"\nrole = \"/role\"\ntext = \"/text\"\n",
            hist.to_string_lossy()
        )
    } else {
        String::new()
    };
    let text =
        format!("schema = 1\nid = \"fakecli\"\ndisplay_name = \"Fake CLI\"\nexecutable = {:?}\n{extra}\n{history}", exe.to_string_lossy());
    std::fs::write(dir.join("fakecli.toml"), text).unwrap();
    let cfg = Config { integrations_dir: Some(dir.clone()), ..Default::default() };
    Env { _t: t, cfg, dir, exe, work, hist }
}

fn fake(adapters: &[Box<dyn AgentAdapter>]) -> Option<&dyn AgentAdapter> {
    adapters.iter().find(|a| a.kind().as_str() == "fakecli").map(|a| a.as_ref())
}

#[test]
fn unapproved_manifests_are_not_registered_and_approval_is_explicit() {
    let e = env("[resume]\nargs = [\"resume\", \"{session_id}\"]", false);
    assert!(fake(&build_adapters(&e.cfg)).is_none(), "an unknown executable is never trusted automatically");
    manifest::approve(&e.dir, "fakecli").unwrap();
    let adapters = build_adapters(&e.cfg);
    assert!(fake(&adapters).is_some());
    // Editing the manifest after approval withdraws trust until approved again.
    let p = e.dir.join("fakecli.toml");
    let text = std::fs::read_to_string(&p).unwrap();
    std::fs::write(&p, text.replace("Fake CLI", "Fake CLI 2")).unwrap();
    assert!(fake(&build_adapters(&e.cfg)).is_none());
}

#[test]
fn capabilities_follow_the_manifest_and_never_include_deletion() {
    let launch_only = env("", false);
    manifest::approve(&launch_only.dir, "fakecli").unwrap();
    let a = build_adapters(&launch_only.cfg);
    let caps = fake(&a).unwrap().capabilities();
    assert!(caps.contains(&Capability::NewSession));
    for c in [Capability::ResumeSession, Capability::ReadHistory, Capability::DiscoverSessions, Capability::DeleteSession] {
        assert!(!caps.contains(&c), "{c:?} is not declared");
    }
    assert!(require_capability(&a, AgentId::new("fakecli").unwrap(), Capability::ResumeSession).is_err());

    let full = env("[resume]\nargs = [\"--resume\", \"{session_id}\"]", true);
    manifest::approve(&full.dir, "fakecli").unwrap();
    let a = build_adapters(&full.cfg);
    let caps = fake(&a).unwrap().capabilities();
    assert!(caps.contains(&Capability::ResumeSession) && caps.contains(&Capability::ReadHistory));
    assert!(!caps.contains(&Capability::DeleteSession), "custom manifests never grant deletion");
}

#[test]
fn launch_specs_are_structured_argument_arrays() {
    let e = env(
        "[new_session]\nargs = [\"--dir={cwd}\", \"--fresh\"]\n[resume]\nargs = [\"--resume\", \"{session_id}\", \"--in\", \"{cwd}\"]",
        false,
    );
    manifest::approve(&e.dir, "fakecli").unwrap();
    let adapters = build_adapters(&e.cfg);
    let a = fake(&adapters).unwrap();
    let new = a.create_new_session_launch_spec(&e.work, None).unwrap();
    assert_eq!(new.program, e.exe);
    assert_eq!(new.args.len(), 2);
    assert_eq!(new.args[0].to_string_lossy(), format!("--dir={}", e.work.display()), "a path with a space stays one argument");
    let spec =
        a.create_resume_launch_spec(&ResumeRequest { native_id: "abc-123".into(), profile: None, cwd: Some(e.work.clone()) }).unwrap();
    assert_eq!(spec.args.len(), 4);
    assert_eq!(spec.args[1].to_string_lossy(), "abc-123");
    // Hostile ids and missing directories are refused, not passed on.
    for bad in ["a b", "x;y", "..\\x", "a&b", ""] {
        assert!(
            a.create_resume_launch_spec(&ResumeRequest { native_id: bad.into(), profile: None, cwd: Some(e.work.clone()) }).is_err(),
            "{bad:?}"
        );
    }
    assert!(a.create_new_session_launch_spec(&e.work.join("missing"), None).is_err());
}

#[test]
fn history_mapping_reads_jsonl_and_nothing_else() {
    let e = env("", true);
    manifest::approve(&e.dir, "fakecli").unwrap();
    let cwd = e.work.to_string_lossy().replace('\\', "\\\\");
    std::fs::write(
        e.hist.join("one.jsonl"),
        format!(
            "{{\"session\":\"s-1\",\"cwd\":\"{cwd}\",\"name\":\"Named chat\",\"at\":\"2026-01-02T03:04:05Z\"}}\n\
             {{\"role\":\"user\",\"text\":\"hello there\"}}\nnot json\n{{\"role\":\"assistant\",\"text\":\"hi\"}}\n{{\"role\":\"tool\",\"text\":\"ignored\"}}\n"
        ),
    )
    .unwrap();
    std::fs::write(e.hist.join("empty.jsonl"), "{\"session\":\"s-2\"}\n").unwrap();
    let adapters = build_adapters(&e.cfg);
    let a = fake(&adapters).unwrap();
    let files = a.discover_sessions();
    assert_eq!(files.len(), 2);
    let parsed: Vec<_> = files.iter().filter_map(|f| a.read_session(f, Content::Index).unwrap()).collect();
    assert_eq!(parsed.len(), 1, "a file without messages is not a conversation");
    let s = &parsed[0].session;
    assert_eq!((s.native_id.as_str(), s.title.as_deref(), s.message_count), ("s-1", Some("Named chat"), 2));
    assert_eq!(s.working_directory.as_deref(), Some(Path::new(&e.work)));
    assert!(s.created_at.is_some() && !s.archived);
}

#[test]
fn invalid_manifest_does_not_block_other_integrations() {
    let e = env("", false);
    manifest::approve(&e.dir, "fakecli").unwrap();
    std::fs::write(e.dir.join("broken.toml"), "schema = 1\nid = \"BAD ID\"").unwrap();
    std::fs::write(e.dir.join("shell.toml"), "schema = 1\nid = \"sneaky\"\ndisplay_name = \"S\"\nexecutable = \"powershell\"\n").unwrap();
    let adapters = build_adapters(&e.cfg);
    assert!(fake(&adapters).is_some(), "the valid, approved integration still loads");
    assert!(!adapters.iter().any(|a| a.kind().as_str() == "sneaky"));
    let statuses: Vec<_> = manifest::load_dir(&e.dir).into_iter().map(|e| e.status).collect();
    assert_eq!(statuses.iter().filter(|s| matches!(s, manifest::Status::Invalid(_))).count(), 2);
}

#[test]
fn disabled_and_missing_executables_are_reported_not_launched() {
    let mut e = env("", false);
    manifest::approve(&e.dir, "fakecli").unwrap();
    e.cfg.agents.others.insert("fakecli".into(), agentterm::config::AgentConfig { enabled: Some(false), ..Default::default() });
    let adapters = build_adapters(&e.cfg);
    assert!(!fake(&adapters).unwrap().launch_enabled(), "disabling affects AgentTerm only");
    // The approved executable disappears: approval no longer matches, so the integration is withdrawn.
    std::fs::remove_file(&e.exe).unwrap();
    assert!(fake(&build_adapters(&e.cfg)).is_none());
}

mod common;

#[test]
fn approved_integrations_appear_in_the_agents_view() {
    let e = env("", false);
    manifest::approve(&e.dir, "fakecli").unwrap();
    let cfg_dir = e.cfg.integrations_dir.clone();
    let (_t, mut app) = common::setup_cfg(|c| c.integrations_dir = cfg_dir);
    app.set_view(agentterm::tui::app::View::Agents);
    let s = common::render(&mut app, 140, 40);
    assert!(s.contains("Fake CLI"), "{s}");
    assert!(app.agents.iter().any(|a| a.id.as_str() == "fakecli"));
}

#[test]
fn known_tools_launch_without_a_manifest_and_nothing_more() {
    let t = tempfile::tempdir().unwrap();
    let work = t.path().join("proj");
    std::fs::create_dir_all(&work).unwrap();
    let stand_in = t.path().join("aider-standin.exe"); // harmless: never executed
    std::fs::write(&stand_in, "").unwrap();
    let mut cfg = Config::default();
    cfg.agents.others.insert("aider".into(), agentterm::config::AgentConfig { executable: Some(stand_in.clone()), ..Default::default() });
    let adapters = build_adapters(&cfg);
    for id in ["copilot", "qwen", "aider"] {
        let a = adapters.iter().find(|a| a.kind().as_str() == id).unwrap_or_else(|| panic!("{id} has a built-in launch descriptor"));
        let caps = a.capabilities();
        assert!(caps.contains(&Capability::NewSession));
        for c in [Capability::ResumeSession, Capability::ReadHistory, Capability::DiscoverSessions, Capability::DeleteSession] {
            assert!(!caps.contains(&c), "{id}: {c:?} is not verified, so not declared");
        }
        assert!(a.discover_sessions().is_empty() && a.storage_roots().is_empty());
    }
    let aider = adapters.iter().find(|a| a.kind().as_str() == "aider").unwrap();
    let spec = aider.create_new_session_launch_spec(&work, None).unwrap();
    assert_eq!((spec.program, spec.args.len(), spec.cwd), (stand_in, 0, Some(work.clone())), "bare tool in the chosen directory");
    assert!(aider.create_new_session_launch_spec(&work.join("missing"), None).is_err());
    // A model runtime is not an agent CLI: detection only.
    assert!(!adapters.iter().any(|a| a.kind().as_str() == "ollama"));
    let d = agentterm::discovery::CATALOG.iter().find(|d| d.id == "ollama").unwrap();
    assert_eq!(d.kind, agentterm::discovery::ToolKind::ModelRuntime);
}

#[test]
fn a_user_manifest_for_a_known_tool_replaces_the_built_in_descriptor() {
    let e = env("", false);
    let text = std::fs::read_to_string(e.dir.join("fakecli.toml"))
        .unwrap()
        .replace("id = \"fakecli\"", "id = \"qwen\"")
        .replace("Fake CLI", "My Qwen");
    std::fs::write(e.dir.join("qwen.toml"), text).unwrap();
    manifest::approve(&e.dir, "qwen").unwrap();
    let adapters = build_adapters(&e.cfg);
    let qwen: Vec<_> = adapters.iter().filter(|a| a.kind().as_str() == "qwen").collect();
    assert_eq!(qwen.len(), 1, "one adapter per id");
    assert_eq!(qwen[0].display_name(), "My Qwen");
}

fn status_of(e: &Env) -> manifest::Status {
    manifest::load_dir(&e.dir).into_iter().find(|x| x.manifest.as_ref().is_some_and(|m| m.id == "fakecli")).unwrap().status
}

fn needs(s: manifest::Status, why: &str) {
    match s {
        manifest::Status::NeedsApproval(m) => assert!(m.contains(why), "expected '{why}' in '{m}'"),
        other => panic!("expected NeedsApproval({why}), got {other:?}"),
    }
}

#[test]
fn approval_is_bound_to_manifest_hash_and_executable_identity() {
    let e = env("", false);
    let a = manifest::approve(&e.dir, "fakecli").unwrap();
    assert!(a.fingerprint.starts_with("sha256:") && a.fingerprint.len() == 7 + 64);
    assert_eq!(a.identity.as_ref().unwrap().sha256.as_ref().map(String::len), Some(64));
    assert_eq!(status_of(&e), manifest::Status::Approved);
    assert!(fake(&build_adapters(&e.cfg)).is_some());

    // Touching the executable without changing its bytes keeps the approval.
    let f = std::fs::OpenOptions::new().write(true).open(&e.exe).unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5)).unwrap();
    drop(f);
    assert_eq!(status_of(&e), manifest::Status::Approved, "same bytes, new timestamp");

    // Replaced with different bytes of the same size (timestamp moved): withdrawn.
    std::fs::write(&e.exe, "").unwrap();
    std::fs::write(&e.exe, "x").unwrap();
    needs(status_of(&e), "replaced or updated");
    assert!(fake(&build_adapters(&e.cfg)).is_none(), "an updated executable is not launchable until re-approved");
    manifest::approve(&e.dir, "fakecli").unwrap();
    assert_eq!(status_of(&e), manifest::Status::Approved);

    // Same size, different bytes, timestamp restored: routine listing trusts size+time, but launching re-hashes.
    let before = std::fs::metadata(&e.exe).unwrap().modified().unwrap();
    std::fs::write(&e.exe, "y").unwrap();
    let f = std::fs::OpenOptions::new().write(true).open(&e.exe).unwrap();
    f.set_modified(before).unwrap();
    drop(f);
    let adapters = build_adapters(&e.cfg);
    let err = fake(&adapters).unwrap().create_new_session_launch_spec(&e.work, None).unwrap_err().to_string();
    assert!(err.contains("changed since you approved"), "{err}");
    manifest::approve(&e.dir, "fakecli").unwrap();
    let adapters = build_adapters(&e.cfg);
    assert!(fake(&adapters).unwrap().create_new_session_launch_spec(&e.work, None).is_ok());

    // Executable removed: the integration is withdrawn with a clear reason, and comes back after re-approval.
    std::fs::remove_file(&e.exe).unwrap();
    needs(status_of(&e), "not available");
    assert!(fake(&build_adapters(&e.cfg)).is_none());
    std::fs::write(&e.exe, "z").unwrap();
    needs(status_of(&e), "replaced or updated");

    // Manifest edit.
    manifest::approve(&e.dir, "fakecli").unwrap();
    let p = e.dir.join("fakecli.toml");
    let t = std::fs::read_to_string(&p).unwrap();
    std::fs::write(&p, format!("{t}\n# edited\n")).unwrap();
    needs(status_of(&e), "manifest changed");
}

#[test]
fn approvals_from_before_content_hashes_are_stale_and_a_different_path_is_detected() {
    let e = env("", false);
    manifest::approve(&e.dir, "fakecli").unwrap();
    // The 0.6.0 format: FNV fingerprint, no identity.
    let exe = e.exe.to_string_lossy().replace('\\', "\\\\");
    std::fs::write(
        e.dir.join("approvals.json"),
        format!("{{\"approved\":{{\"fakecli\":{{\"fingerprint\":\"0123456789abcdef:100\",\"executable\":\"{exe}\"}}}}}}"),
    )
    .unwrap();
    needs(status_of(&e), "predates content hashes");
    assert!(fake(&build_adapters(&e.cfg)).is_none());

    // Approved path differs from where the manifest resolves now.
    manifest::approve(&e.dir, "fakecli").unwrap();
    let mut all = manifest::Approvals::load(&e.dir);
    all.approved.get_mut("fakecli").unwrap().executable = "C:\\somewhere\\else.exe".into();
    all.save(&e.dir).unwrap();
    needs(status_of(&e), "different file");
    // Custom integrations never gain deletion, approved or not.
    manifest::approve(&e.dir, "fakecli").unwrap();
    let adapters = build_adapters(&e.cfg);
    assert!(!fake(&adapters).unwrap().capabilities().contains(&Capability::DeleteSession));
}
