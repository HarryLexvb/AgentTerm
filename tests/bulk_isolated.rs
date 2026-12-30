//! Bulk deletion end to end through the real `agentterm` binary against a fully isolated home: temporary directories,
//! synthetic Codex and Claude histories (including a compressed rollout) and a controlled process list.
//!
//! Evidence class: ISOLATED INTEGRATION. The production guard is never disabled; only the process *list* it reads is
//! replaced, through the debug-build-only `AGENTTERM_TEST_PROCESSES` hook (release builds ignore it). This is not
//! evidence about real agent processes or real histories.
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, SystemTime};

const ZST_ID: &str = "01a00000-0000-7000-8000-0000000000d1";

struct Env {
    _t: tempfile::TempDir,
    home: PathBuf,
    root: PathBuf,
    proj_a: PathBuf,
}

fn json_path(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn age(p: &Path) {
    let f = std::fs::File::options().write(true).open(p).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(7200)).unwrap();
}

fn codex_file(root: &Path, n: u32, cwd: &Path) -> PathBuf {
    let id = format!("22222222-0000-4000-8000-{n:012}");
    let d = root.join("codex/sessions/2026/12");
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join(format!("rollout-x-{id}.jsonl"));
    std::fs::write(&p, format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":\"{}\",\"timestamp\":\"2026-12-01T10:00:00Z\"}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"disposable {n}\"}}]}}}}\n", json_path(cwd))).unwrap();
    age(&p);
    p
}

fn env() -> (Env, Vec<PathBuf>, PathBuf, PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().to_path_buf();
    let (home, a, b) = (root.join("home"), root.join("proj_a"), root.join("proj_b"));
    for d in [&home, &a, &b, &root.join("claude/projects/c")] {
        std::fs::create_dir_all(d).unwrap();
    }
    let codex = vec![codex_file(&root, 1, &a), codex_file(&root, 2, &a), codex_file(&root, 3, &b)];
    // Compressed rollout in project B (the fixture's own cwd is synthetic).
    let zst_dir = root.join("codex/sessions/2026/01/01");
    std::fs::create_dir_all(&zst_dir).unwrap();
    let zst = zst_dir.join(format!("rollout-2026-01-01T00-00-00-{ZST_ID}.jsonl.zst"));
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rollout-synthetic.jsonl.zst"), &zst).unwrap();
    age(&zst);
    let claude = root.join("claude/projects/c/33333333-0000-4000-8000-000000000001.jsonl");
    std::fs::write(&claude, format!("{{\"type\":\"user\",\"sessionId\":\"33333333-0000-4000-8000-000000000001\",\"cwd\":\"{}\",\"timestamp\":\"2026-12-01T10:00:00Z\",\"message\":{{\"role\":\"user\",\"content\":\"claude disposable\"}}}}\n", json_path(&b))).unwrap();
    age(&claude);
    let (ce, ae) = (root.join("fake-codex.cmd"), root.join("fake-claude.cmd"));
    std::fs::write(&ce, "@echo off\r\n").unwrap();
    std::fs::write(&ae, "@echo off\r\n").unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[agents.codex]\nexecutable = '{}'\nhome = '{}'\n[agents.claude]\nexecutable = '{}'\nhome = '{}'\n",
            ce.display(),
            root.join("codex").display(),
            ae.display(),
            root.join("claude").display()
        ),
    )
    .unwrap();
    (Env { _t: t, home, root, proj_a: a }, codex, zst, claude)
}

fn run(e: &Env, procs: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_agentterm"))
        .env("AGENTTERM_HOME", &e.home)
        .env_remove("CODEX_HOME")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("WT_SESSION")
        .env("AGENTTERM_TEST_PROCESSES", procs)
        .args(args)
        .output()
        .unwrap()
}
fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

#[test]
fn bulk_deletion_guard_typed_confirmation_scope_quarantine_restore_and_compressed_history() {
    let (e, codex, zst, claude) = env();
    let all_codex: Vec<&PathBuf> = codex.iter().chain(std::iter::once(&zst)).collect();
    let still = |files: &[&PathBuf]| files.iter().all(|f| f.is_file());
    assert!(run(&e, "explorer.exe", &["refresh"]).status.success());

    // 1. The production guard with a controlled ACTIVE-process fixture: a bulk deletion cannot tell which
    //    conversation a running Codex uses, so every Codex conversation is skipped even with the typed phrase.
    let o = run(&e, "codex.exe,explorer.exe", &["delete-history", "--agent", "codex", "--yes", "--confirm", "DELETE 4"]);
    let t = text(&o);
    assert!(t.contains("appears to be running") && t.contains("Nothing to delete"), "{t}");
    assert!(still(&all_codex) && claude.is_file(), "nothing removed while an agent runs");

    // 2. Idle process fixture. Preview never deletes; a wrong or missing phrase deletes nothing.
    let o = run(&e, "explorer.exe", &["delete-history", "--agent", "codex"]);
    assert!(text(&o).contains("Preview only") && still(&all_codex), "{}", text(&o));
    for phrase in ["delete 4", "DELETE 3", "DELETE"] {
        let o = run(&e, "explorer.exe", &["delete-history", "--agent", "codex", "--yes", "--confirm", phrase]);
        assert!(!o.status.success() && still(&all_codex), "wrong phrase '{phrase}' deletes nothing: {}", text(&o));
    }

    // 3. Scope: project A only. Project B's conversations, the compressed one and Claude's stay untouched.
    let o = run(&e, "explorer.exe", &["delete-history", "--project", &e.proj_a.to_string_lossy(), "--yes", "--confirm", "DELETE 2"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(!codex[0].exists() && !codex[1].exists(), "project A removed");
    assert!(codex[2].is_file() && zst.is_file() && claude.is_file(), "scope enforced: B, compressed and Claude intact");

    // 4. The agent scope removes the rest of Codex including the compressed rollout, never Claude.
    let o = run(&e, "explorer.exe", &["delete-history", "--agent", "codex", "--yes", "--confirm", "DELETE 2"]);
    assert!(o.status.success() && !codex[2].exists() && !zst.exists(), "{}", text(&o));
    assert!(claude.is_file(), "other agent untouched");
    let zst_bytes_in_trash = std::fs::read_dir(e.home.join("data/trash"))
        .unwrap()
        .flatten()
        .flat_map(|b| std::fs::read_dir(b.path().join("codex")).into_iter().flatten().flatten())
        .find(|f| f.file_name().to_string_lossy().ends_with(".jsonl.zst"))
        .expect("compressed file quarantined under its own name");
    assert_eq!(
        std::fs::read(zst_bytes_in_trash.path()).unwrap(),
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rollout-synthetic.jsonl.zst")).unwrap(),
        "quarantine kept the compressed bytes"
    );

    // 5. Restoration: list, restore with explicit --yes, never overwrite.
    let l = text(&run(&e, "explorer.exe", &["quarantine", "list"]));
    assert!(l.matches("restorable").count() >= 4, "{l}");
    std::fs::write(&codex[2], "someone's newer conversation").unwrap(); // occupy one destination
    let batches: Vec<String> =
        std::fs::read_dir(e.home.join("data/trash")).unwrap().flatten().map(|b| b.file_name().to_string_lossy().into_owned()).collect();
    let before = text(&run(&e, "explorer.exe", &["quarantine", "restore", &batches[0]]));
    assert!(before.contains("Preview only"), "restoring needs --yes: {before}");
    for b in &batches {
        run(&e, "explorer.exe", &["quarantine", "restore", b, "--yes"]);
    }
    assert!(
        zst.is_file()
            && std::fs::read(&zst).unwrap()
                == std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rollout-synthetic.jsonl.zst")).unwrap(),
        "compressed rollout restored byte for byte"
    );
    assert_eq!(std::fs::read_to_string(&codex[2]).unwrap(), "someone's newer conversation", "an existing file is never overwritten");
    assert!(codex[0].is_file() && codex[1].is_file());
    // 6. Real histories were never involved: every path used lives under the temporary root.
    assert!(codex.iter().chain([&zst, &claude]).all(|f| f.starts_with(&e.root)));
}
