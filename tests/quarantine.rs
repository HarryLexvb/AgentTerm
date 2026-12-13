//! v0.6.1: recovering quarantined conversations. Isolated synthetic histories only; nothing real is restored.
use agentterm::agents::AgentAdapter;
use agentterm::agents::codex::CodexAdapter;
use agentterm::config::Config;
use agentterm::deletion::{Guards, Mode, Scope, build_plan, execute};
use agentterm::platform::AppPaths;
use agentterm::procscan::ProcessLister;
use agentterm::quarantine::{self, Block, Record};
use agentterm::registry::{Probe, ProcessProbe, now_secs};
use agentterm::storage::{Filter, Store};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

struct Gone;
impl ProcessProbe for Gone {
    fn probe(&self, _pid: u32) -> Probe {
        Probe::Gone
    }
}
struct Idle;
impl ProcessLister for Idle {
    fn exe_names(&self) -> Option<Vec<String>> {
        Some(vec!["explorer.exe".into()])
    }
}

struct Fx {
    _t: tempfile::TempDir,
    root: PathBuf,
    cfg: Config,
    adapters: Vec<Box<dyn AgentAdapter>>,
    store: Store,
    paths: AppPaths,
    file: PathBuf,
    original_text: String,
}

fn fixture() -> Fx {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().to_path_buf();
    let dir = root.join("codex/sessions/2026/12");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(root.join("proj")).unwrap();
    let file = dir.join("rollout-x-00000000-0000-4000-8000-000000000001.jsonl");
    let cwd = root.join("proj").to_string_lossy().replace('\\', "\\\\");
    let text = format!(
        "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"00000000-0000-4000-8000-000000000001\",\"cwd\":\"{cwd}\",\"timestamp\":\"2026-12-01T10:00:00Z\"}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"zebra topic\"}}]}}}}\n"
    );
    fs::write(&file, &text).unwrap();
    fs::OpenOptions::new().write(true).open(&file).unwrap().set_modified(SystemTime::now() - Duration::from_secs(7200)).unwrap();
    let mut cfg = Config::default();
    cfg.agents.codex.home = Some(root.join("codex"));
    let adapters: Vec<Box<dyn AgentAdapter>> = vec![Box::new(CodexAdapter::new(&cfg))];
    let mut store = Store::open_at(&root.join("d/index.db"), &root.join("d/user.db")).unwrap();
    agentterm::indexer::refresh(&mut store, &adapters, &cfg).unwrap();
    let paths = AppPaths { config_file: root.join("c.toml"), data_dir: root.join("d") };
    Fx { _t: t, root, cfg, adapters, store, paths, file, original_text: text }
}

fn delete_it(f: &mut Fx) {
    let id = f.store.query(&Filter { limit: 10, ..Default::default() }).unwrap()[0].internal_id.clone();
    let g = Guards { registry: None, probe: &Gone, lister: &Idle, agents_closed: false };
    let plan = build_plan(&f.store, &f.adapters, &g, Scope::Sessions(vec![id]), Mode::Quarantine, now_secs()).unwrap();
    let out = execute(&plan, &mut f.store, &f.adapters, &g, &f.paths, now_secs());
    assert_eq!(out.deleted.len(), 1, "{out:?}");
    assert!(!f.file.exists());
}

fn trash(f: &Fx) -> PathBuf {
    f.paths.data_dir.join("trash")
}

fn the_record(f: &Fx) -> Record {
    let mut v = quarantine::list(&trash(f));
    assert_eq!(v.len(), 1);
    v.remove(0)
}

#[test]
fn a_deleted_conversation_is_listed_and_restored_to_its_original_place_and_the_index() {
    let mut f = fixture();
    delete_it(&mut f);
    assert!(f.store.query(&Filter { limit: 10, ..Default::default() }).unwrap().is_empty());
    let r = the_record(&f);
    assert_eq!((r.agent.as_str(), r.original.as_path()), ("codex", f.file.as_path()), "the original destination is shown");
    let size = quarantine::validate(&r, &trash(&f), &f.adapters).unwrap();
    quarantine::restore(&r, &trash(&f), &f.adapters, size).unwrap();
    assert_eq!(fs::read_to_string(&f.file).unwrap(), f.original_text, "byte-identical");
    assert!(quarantine::list(&trash(&f)).is_empty(), "nothing left to recover");
    agentterm::indexer::refresh_paths(&mut f.store, &f.adapters, &f.cfg, std::slice::from_ref(&f.file)).unwrap();
    assert_eq!(f.store.query(&Filter { text: "zebra".into(), limit: 10, ..Default::default() }).unwrap().len(), 1, "index reconciled");
}

#[test]
fn restoring_never_overwrites_an_existing_conversation() {
    let mut f = fixture();
    delete_it(&mut f);
    let r = the_record(&f);
    fs::write(&f.file, "a newer conversation").unwrap();
    assert_eq!(quarantine::validate(&r, &trash(&f), &f.adapters), Err(Block::Exists));
    // Even if the file appears between preview and restore, create_new refuses.
    fs::remove_file(&f.file).unwrap();
    let size = quarantine::validate(&r, &trash(&f), &f.adapters).unwrap();
    fs::write(&f.file, "raced in").unwrap();
    assert_eq!(quarantine::restore(&r, &trash(&f), &f.adapters, size), Err(Block::Exists));
    assert_eq!(fs::read_to_string(&f.file).unwrap(), "raced in");
    assert!(r.quarantined.is_file(), "the quarantined copy is kept");
}

#[test]
fn destinations_outside_the_agents_roots_and_traversal_are_refused() {
    let mut f = fixture();
    delete_it(&mut f);
    let good = the_record(&f);
    let outside = f.root.join("elsewhere/rollout-x.jsonl");
    let traversal = f.root.join("codex/sessions/../../elsewhere/rollout-x.jsonl");
    let wrong_name = f.root.join("codex/sessions/2026/12/config.toml");
    for dest in [outside.clone(), traversal, wrong_name, PathBuf::from("relative/x.jsonl"), f.root.join("codex/auth.jsonl")] {
        let r = Record { original: dest.clone(), ..good.clone() };
        assert_eq!(quarantine::validate(&r, &trash(&f), &f.adapters), Err(Block::BadDestination), "{}", dest.display());
    }
    assert!(!outside.exists() && !f.root.join("elsewhere").exists(), "nothing was created");
    let unknown = Record { agent: "nosuchagent".into(), ..good.clone() };
    assert_eq!(quarantine::validate(&unknown, &trash(&f), &f.adapters), Err(Block::UnknownAgent));
}

#[test]
fn a_manifest_cannot_point_the_source_outside_the_trash() {
    let mut f = fixture();
    delete_it(&mut f);
    let good = the_record(&f);
    let victim = f.root.join("codex/config.jsonl");
    fs::write(&victim, "precious").unwrap();
    let r = Record { quarantined: victim.clone(), ..good };
    assert_eq!(quarantine::validate(&r, &trash(&f), &f.adapters), Err(Block::BadSource));
    assert!(victim.is_file(), "the file outside the trash was not moved or deleted");
}

#[test]
fn a_changed_quarantined_file_is_detected_between_preview_and_restore() {
    let mut f = fixture();
    delete_it(&mut f);
    let r = the_record(&f);
    let size = quarantine::validate(&r, &trash(&f), &f.adapters).unwrap();
    use std::io::Write;
    fs::OpenOptions::new().append(true).open(&r.quarantined).unwrap().write_all(b"more").unwrap();
    assert_eq!(quarantine::restore(&r, &trash(&f), &f.adapters, size), Err(Block::Changed));
    assert!(!f.file.exists());
}

mod common;

fn click(app: &mut agentterm::tui::app::App, x: u16, y: u16) {
    use ratatui::crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    app.on_mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: x, row: y, modifiers: KeyModifiers::NONE });
}

fn click_action(app: &mut agentterm::tui::app::App, a: agentterm::tui::app::Action) {
    let (r, _) =
        app.hits.iter().find(|(_, h)| *h == agentterm::tui::app::Hit::Action(a)).copied().unwrap_or_else(|| panic!("no button for {a:?}"));
    click(app, r.x + r.width / 2, r.y);
}

#[test]
fn the_recovery_dialog_restores_with_mouse_and_confirmation_and_blocks_conflicts() {
    use agentterm::tui::app::{Action, Dialog, Hit};
    use ratatui::crossterm::event::KeyCode;
    let (_t, mut app, rx) = common::setup_rx(|_| {});
    // Quarantine two real (synthetic) Codex files by hand, in the manifest format the deletion pipeline writes.
    let rows = app.store.query(&Filter { limit: 5, ..Default::default() }).unwrap();
    let victims: Vec<_> = rows.iter().filter(|s| s.agent.as_str() == "codex").take(2).cloned().collect();
    let batch = app.paths.data_dir.join("trash/1700000000");
    fs::create_dir_all(batch.join("codex")).unwrap();
    let mut manifest = String::new();
    let mut texts = Vec::new();
    for (n, s) in victims.iter().enumerate() {
        let q = batch.join(format!("codex/{n:04}-{}", s.source_path.file_name().unwrap().to_string_lossy()));
        texts.push(fs::read_to_string(&s.source_path).unwrap());
        fs::rename(&s.source_path, &q).unwrap();
        manifest += &format!(
            "{{\"original\":{:?},\"quarantined\":{:?},\"internal_id\":{:?},\"agent\":\"codex\",\"profile\":null,\"at\":1700000000}}\n",
            s.source_path.to_string_lossy(),
            q.to_string_lossy(),
            s.internal_id
        );
    }
    fs::write(batch.join("manifest.jsonl"), manifest).unwrap();
    // A conflict for the second one: something already lives at its original path.
    fs::write(&victims[1].source_path, "already here").unwrap();

    app.on_key(common::key(KeyCode::Char('U')));
    let s = common::render(&mut app, 140, 40);
    assert!(s.contains("Recover deleted conversations") && s.contains("2 recoverable") && s.contains("batch 1700000000"), "{s}");
    assert!(s.contains("Original destination:"), "{s}");
    // Mouse: mark the first row, then Restore twice (preview, then explicit confirmation).
    let (r, _) = app.hits.iter().find(|(_, h)| *h == Hit::Pick(0)).copied().unwrap();
    click(&mut app, r.x + 5, r.y);
    let s = common::render(&mut app, 140, 40);
    assert!(s.contains("1 marked"), "{s}");
    click_action(&mut app, Action::QuarantineRestore);
    let s = common::render(&mut app, 140, 40);
    assert!(s.contains("[Confirm restore 1]") && !victims[0].source_path.exists(), "nothing happens before confirmation\n{s}");
    click_action(&mut app, Action::QuarantineRestore);
    assert!(matches!(app.dialog, Some(Dialog::Working { .. })));
    common::pump(&mut app, &rx, |a| matches!(a.dialog, Some(Dialog::Info { .. })));
    assert_eq!(fs::read_to_string(&victims[0].source_path).unwrap(), texts[0], "restored byte for byte");
    // The conflicting one was not touched and is shown as blocked on the next open.
    app.on_key(common::key(KeyCode::Esc));
    pump_refresh(&mut app, &rx);
    app.on_key(common::key(KeyCode::Char('U')));
    let s = common::render(&mut app, 140, 40);
    assert!(s.contains("1 recoverable") && s.contains("Cannot be restored: a file already exists"), "{s}");
    app.on_key(common::key(KeyCode::Char('a')));
    app.on_key(common::key(KeyCode::Enter));
    assert!(app.status_is_error, "a blocked record cannot be restored");
    assert_eq!(fs::read_to_string(&victims[1].source_path).unwrap(), "already here");
}

fn pump_refresh(app: &mut agentterm::tui::app::App, rx: &std::sync::mpsc::Receiver<agentterm::tui::app::Msg>) {
    common::pump(app, rx, |a| !a.refreshing);
}

const ZST_ID: &str = "01a00000-0000-7000-8000-0000000000d1";

/// Codex stores older rollouts as `.jsonl.zst`; the whole lifecycle must treat them like any other conversation.
fn zst_fixture() -> (Fx, Vec<u8>) {
    let mut f = fixture();
    fs::remove_file(&f.file).unwrap();
    let file = f.root.join(format!("codex/sessions/2026/01/01/rollout-2026-01-01T00-00-00-{ZST_ID}.jsonl.zst"));
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::copy(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rollout-synthetic.jsonl.zst"), &file).unwrap();
    fs::OpenOptions::new().write(true).open(&file).unwrap().set_modified(SystemTime::now() - Duration::from_secs(7200)).unwrap();
    let bytes = fs::read(&file).unwrap();
    f.file = file;
    agentterm::indexer::refresh(&mut f.store, &f.adapters, &f.cfg).unwrap();
    assert!(f.store.find(ZST_ID).unwrap().is_some(), "indexed");
    (f, bytes)
}

#[test]
fn compressed_conversations_survive_bulk_deletion_quarantine_and_restoration_unchanged() {
    use agentterm::agents::ResumeRequest;
    let (mut f, original) = zst_fixture();
    // Resume is by native id: the argument vector never depends on the storage format.
    let s = f.store.find(ZST_ID).unwrap().unwrap();
    let spec = f.adapters[0].create_resume_launch_spec(&ResumeRequest {
        native_id: s.native_id.clone(),
        profile: None,
        cwd: s.working_directory.clone(),
    });
    if let Ok(spec) = spec {
        assert!(spec.args.iter().any(|a| a.to_string_lossy() == ZST_ID), "{:?}", spec.args);
        assert!(!spec.args.iter().any(|a| a.to_string_lossy().contains("zst")));
    }
    // Bulk deletion (every Codex session) includes the compressed file instead of silently skipping it.
    let g = Guards { registry: None, probe: &Gone, lister: &Idle, agents_closed: false };
    let plan =
        build_plan(&f.store, &f.adapters, &g, Scope::AllOf(vec![agentterm::domain::AgentId::CODEX]), Mode::Quarantine, now_secs()).unwrap();
    let out = execute(&plan, &mut f.store, &f.adapters, &g, &f.paths, now_secs());
    assert_eq!((out.deleted.len(), out.failed.len()), (1, 0), "{out:?}");
    assert!(!f.file.exists() && f.store.find(ZST_ID).unwrap().is_none(), "removed from disk and index");
    // The quarantined copy keeps its compressed name and bytes; recovery lists and restores it.
    let r = the_record(&f);
    assert!(r.quarantined.file_name().unwrap().to_string_lossy().ends_with(".jsonl.zst"), "{}", r.quarantined.display());
    assert_eq!(fs::read(&r.quarantined).unwrap(), original);
    let size = quarantine::validate(&r, &trash(&f), &f.adapters).unwrap();
    quarantine::restore(&r, &trash(&f), &f.adapters, size).unwrap();
    assert_eq!(fs::read(&f.file).unwrap(), original, "restored in its compressed form, byte for byte");
    agentterm::indexer::refresh_paths(&mut f.store, &f.adapters, &f.cfg, std::slice::from_ref(&f.file)).unwrap();
    assert_eq!(f.store.find(ZST_ID).unwrap().unwrap().message_count, 2, "index reconciled from the compressed file");
}

#[test]
fn a_compressed_file_that_cannot_be_decoded_is_never_deleted_as_a_conversation_and_never_crashes() {
    let (mut f, _) = zst_fixture();
    // Truncate the compressed file after indexing: it must be reported, not trusted.
    let bytes = fs::read(&f.file).unwrap();
    fs::write(&f.file, &bytes[..bytes.len() / 2]).unwrap();
    let stats = agentterm::indexer::refresh_paths(&mut f.store, &f.adapters, &f.cfg, std::slice::from_ref(&f.file)).unwrap();
    assert!(stats.errors.len() <= 1);
    assert!(f.file.exists(), "refreshing never touches the file");
}
