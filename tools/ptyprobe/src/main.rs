//! Real-ConPTY verification harness for AgentTerm (Windows). It runs the release binary inside a pseudo console,
//! feeds keys/mouse/resize and inspects the resulting screen through a VT parser.
//!
//! Everything runs against a synthetic temporary home: histories are generated here, `USERPROFILE`/`APPDATA`/
//! `LOCALAPPDATA` point into it, and no real agent, account or history is touched.
//!
//! Usage: `ptyprobe <path-to-agentterm.exe> [--dump]` (run from this directory with `cargo run --release -- ...`).
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Term {
    parser: vt100::Parser,
    raw: Vec<u8>,
}

struct Session {
    master: Box<dyn portable_pty::MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    term: Arc<Mutex<Term>>,
}

fn arg_value_early(name: &str) -> Option<String> {
    std::env::args().skip_while(|a| a != name).nth(1)
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }
}

fn start(exe: &str, home: &str, args: &[&str], cols: u16, rows: u16, envs: &[(&str, &str)]) -> Session {
    let pair = native_pty_system().openpty(size(cols, rows)).expect("openpty");
    let mut cmd = CommandBuilder::new(exe);
    for a in args {
        cmd.arg(a);
    }
    cmd.env("AGENTTERM_HOME", home);
    cmd.env("USERPROFILE", home);
    cmd.env("HOME", home);
    cmd.env("APPDATA", home);
    cmd.env("LOCALAPPDATA", home);
    cmd.env("COLORTERM", "truecolor");
    cmd.env_remove("NO_COLOR");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let child = pair.slave.spawn_command(cmd).expect("spawn");
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().unwrap();
    let writer = pair.master.take_writer().unwrap();
    let term = Arc::new(Mutex::new(Term { parser: vt100::Parser::new(rows, cols, 0), raw: Vec::new() }));
    let t2 = term.clone();
    let w2: Arc<Mutex<Option<()>>> = Arc::new(Mutex::new(None));
    let _ = w2;
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut t = t2.lock().unwrap();
            t.raw.extend_from_slice(&buf[..n]);
            t.parser.process(&buf[..n]);
        }
    });
    let mut s = Session { master: pair.master, writer, child, term };
    // ConPTY asks for the cursor position at startup; answer so it never waits.
    s.send("\x1b[1;1R");
    s
}

impl Session {
    fn send(&mut self, s: &str) {
        self.writer.write_all(s.as_bytes()).unwrap();
        self.writer.flush().unwrap();
    }
    fn resize(&mut self, cols: u16, rows: u16) {
        self.master.resize(size(cols, rows)).unwrap();
        self.term.lock().unwrap().parser.set_size(rows, cols);
    }
    fn screen(&self) -> String {
        let t = self.term.lock().unwrap();
        let scr = t.parser.screen();
        let (_, cols) = scr.size();
        scr.rows(0, cols).collect::<Vec<_>>().join("
")
    }
    fn wait_for(&self, needle: &str, secs: u64) -> bool {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(secs) {
            if self.screen().contains(needle) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }
    fn settle(&self) {
        std::thread::sleep(Duration::from_millis(350));
    }
    fn exited(&mut self, secs: u64) -> bool {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(secs) {
            if let Ok(Some(_)) = self.child.try_wait() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }
}

static FAILS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
fn check(name: &str, ok: bool, detail: impl FnOnce() -> String) {
    if ok {
        println!("PASS  {name}");
    } else {
        FAILS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        println!("FAIL  {name}\n{}", detail());
    }
}

fn main() {
    let exe = std::env::args().nth(1).expect("usage: ptyprobe <agentterm.exe> [--dump]");
    let tmp = std::env::temp_dir().join(format!("agentterm-ptyprobe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let home = tmp.to_string_lossy().into_owned();
    write_fixture(&tmp);
    let dump = std::env::args().any(|a| a == "--dump");

    // `--bench <home> --expect <n>`: black-box timings of the TUI on an existing home (see tools/bench/run.ps1):
    // READY_MS = spawn until the header shows the indexed session count, NAV_MS = 200 Down keys + a search marker echoed.
    if let Some(h) = arg_value_early("--bench") {
        let expect = arg_value_early("--expect").unwrap_or_default();
        let t0 = Instant::now();
        let mut s = start(&exe, &h, &[], 160, 40, &[]);
        let ok = s.wait_for(&format!("Codex {expect} "), 120);
        println!("READY_MS {} ok={ok}", t0.elapsed().as_millis());
        println!("PID {}", s.child.process_id().unwrap_or(0));
        std::thread::sleep(Duration::from_secs(2));
        let t1 = Instant::now();
        s.send(&"[B".repeat(200));
        s.send("/zzqmarker");
        let seen = s.wait_for("zzqmarker", 60);
        println!("NAV_MS {} ok={seen}", t1.elapsed().as_millis());
        if let Some(secs) = arg_value_early("--hold").and_then(|v| v.parse::<u64>().ok()) {
            std::thread::sleep(Duration::from_secs(secs));
        }
        s.send("");
        s.send("q");
        s.exited(10);
        return;
    }
    // `--idle <secs> --home <dir>`: run the TUI against an existing home and keep it open (for external CPU/memory sampling).
    let arg_value = |name: &str| std::env::args().skip_while(|a| a != name).nth(1);
    if let Some(secs) = arg_value("--idle").and_then(|v| v.parse::<u64>().ok()) {
        let h = arg_value("--home").unwrap_or_else(|| home.clone());
        let mut s = start(&exe, &h, &[], 160, 40, &[]);
        s.wait_for("AgentTerm v", 30);
        println!("PID {}", s.child.process_id().unwrap_or(0));
        std::thread::sleep(Duration::from_secs(secs));
        s.send("q");
        println!("exited: {}", s.exited(10));
        return;
    }
    // ---------- scenario 1: layouts, resize, keys, mouse, themes, normal exit ----------
    let mut s = start(&exe, &home, &[], 160, 40, &[]);
    check("starts and shows header (wide)", s.wait_for("AgentTerm v", 20), || s.screen());
    s.wait_for("sessions", 1);
    std::thread::sleep(Duration::from_secs(3)); // initial indexing
    s.settle();
    let wide = s.screen();
    if dump {
        println!("--- 160x40\n{wide}");
    }
    check("wide: details panel + both lists", wide.contains("Details") && wide.contains("CODEX (") && wide.contains("CLAUDE CODE ("), || wide.clone());
    check("wide: header reports layout and size", wide.contains("wide 160x40"), || wide.lines().next().unwrap_or("").to_string());
    {
        let t = s.term.lock().unwrap();
        let scr = t.parser.screen();
        check("alt screen active", scr.alternate_screen(), || "not alternate".into());
        check("mouse capture on", scr.mouse_protocol_mode() != vt100::MouseProtocolMode::None, || "no mouse".into());
    }

    for (w, h, mode) in [(110u16, 32u16, "standard 110x32"), (80, 24, "compact 80x24"), (50, 16, "CLAUDE "), (30, 10, "too small"), (50, 16, "CLAUDE "), (100, 30, "standard 100x30"), (160, 40, "wide 160x40")] {
        s.resize(w, h);
        s.send("\x1b[0m"); // harmless nudge; real redraw is driven by the resize event
        s.settle();
        let ok = s.wait_for(if mode == "too small" { "too small" } else { mode }, 3) || s.wait_for("Terminal too small", 1);
        let scr = s.screen();
        if dump {
            println!("--- {w}x{h} ({mode})\n{scr}");
        }
        check(&format!("resize -> {mode}"), ok, || scr.clone());
        let widest = scr.lines().map(|l| l.chars().count()).max().unwrap_or(0);
        check(&format!("resize {w}x{h}: no line wider than viewport"), widest <= w as usize, || format!("widest {widest}"));
        check(&format!("resize {w}x{h}: no more rows than viewport"), scr.lines().count() <= h as usize, || format!("{} rows", scr.lines().count()));
    }

    // keyboard + state preserved
    s.send("3"); // unified
    s.settle();
    check("key 3 -> Unified view", s.wait_for("UNIFIED (", 3), || s.screen());
    s.send("\x1b[B\x1b[B\x1b[B"); // Down x3
    s.settle();
    s.send("/");
    s.send("the");
    s.settle();
    check("search typing shows query and result count", s.wait_for("Search: the", 3) && s.screen().contains("result"), || s.screen());
    s.resize(70, 20);
    s.settle();
    let scr = s.screen();
    check("resize keeps search text + focus mode", scr.contains("Search: the"), || scr.clone());
    s.send("\r"); // leave search mode
    s.send("\x1b"); // clear search
    s.settle();
    s.resize(140, 36);
    s.settle();
    // theme dialog
    s.send("\x1b[17~"); // F6
    check("F6 opens theme dialog", s.wait_for("Color mode:", 3), || s.screen());
    s.send("\x1b[B"); // Down -> Midnight preview
    s.settle();
    let preview_bg = {
        let t = s.term.lock().unwrap();
        let c = t.parser.screen().cell(0, 0).map(|c| c.bgcolor());
        format!("{c:?}")
    };
    s.send("\x1b"); // cancel
    s.settle();
    let restored_bg = {
        let t = s.term.lock().unwrap();
        let c = t.parser.screen().cell(0, 0).map(|c| c.bgcolor());
        format!("{c:?}")
    };
    check("theme preview changes colors and Esc restores them", preview_bg != restored_bg && !s.screen().contains("Color mode:"), || format!("{preview_bg} vs {restored_bg}"));
    // help dialog + mouse click outside closes
    s.send("?");
    check("? opens help", s.wait_for("Esc close", 3), || s.screen());
    s.send("\x1b[<0;1;1M\x1b[<0;1;1m"); // click top-left (outside dialog)
    s.settle();
    check("mouse click outside closes help", !s.screen().contains("Esc close"), || s.screen());
    // mouse: click a tab (SGR mode 1006)
    s.send("1");
    s.settle();
    let tabs_row = s.screen().lines().position(|l| l.contains("Show:") && l.contains("Favorites")).unwrap_or(1);
    let col = s.screen().lines().nth(tabs_row).unwrap().find("Claude").unwrap() as u16 + 2;
    s.send(&format!("\x1b[<0;{};{}M\x1b[<0;{};{}m", col, tabs_row + 1, col, tabs_row + 1));
    s.settle();
    check("mouse click on a History filter chip switches view", s.wait_for("CLAUDE CODE (", 3) && s.screen().contains("Show:"), || s.screen());
    // preview + wheel
    s.send(" ");
    check("space opens preview", s.wait_for("Preview:", 3), || s.screen());
    s.send("\x1b[<65;60;15M"); // wheel down
    s.settle();
    s.send("\x1b");
    s.settle();
    check("Esc closes preview", !s.screen().contains("Preview:"), || s.screen());
    s.send("q");
    let exited = s.exited(5);
    check("q exits the process", exited, || "still running".into());
    std::thread::sleep(Duration::from_millis(300));
    {
        let t = s.term.lock().unwrap();
        let scr = t.parser.screen();
        let raw = String::from_utf8_lossy(&t.raw);
        check("exit: left alternate screen", !scr.alternate_screen(), || "still alternate".into());
        check("exit: mouse capture disabled", scr.mouse_protocol_mode() == vt100::MouseProtocolMode::None, || format!("{:?}", scr.mouse_protocol_mode()));
        check("exit: cursor visible", !scr.hide_cursor(), || "cursor hidden".into());
        check("exit: emitted explicit restore sequences", raw.contains("\x1b[?1049l") && raw.contains("\x1b[?25h"), || "missing 1049l/25h".into());
    }

    // ---------- scenario 2: Ctrl+C restores the terminal ----------
    let mut s = start(&exe, &home, &[], 120, 30, &[]);
    s.wait_for("AgentTerm v", 20);
    s.settle();
    s.send("\x03");
    check("Ctrl+C exits", s.exited(5), || "still running".into());
    std::thread::sleep(Duration::from_millis(300));
    {
        let t = s.term.lock().unwrap();
        let scr = t.parser.screen();
        check("Ctrl+C: terminal restored", !scr.alternate_screen() && scr.mouse_protocol_mode() == vt100::MouseProtocolMode::None && !scr.hide_cursor(), || "not restored".into());
    }

    // ---------- scenario 3: NO_COLOR and --no-color emit no colors ----------
    for (label, args, envs) in [("NO_COLOR env", vec![], vec![("NO_COLOR", "1"), ("COLORTERM", ""), ("WT_SESSION", "")]), ("--no-color flag", vec!["--no-color"], vec![])] {
        let mut s = start(&exe, &home, &args, 120, 30, &envs);
        s.wait_for("AgentTerm v", 20);
        s.settle();
        let coloured = {
            let t = s.term.lock().unwrap();
            let scr = t.parser.screen();
            let mut n = 0;
            for r in 0..30 {
                for c in 0..120 {
                    if let Some(cell) = scr.cell(r, c) {
                        if cell.fgcolor() != vt100::Color::Default || cell.bgcolor() != vt100::Color::Default {
                            n += 1;
                        }
                    }
                }
            }
            n
        };
        check(&format!("{label}: zero colored cells"), coloured == 0, || format!("{coloured} colored cells"));
        let reversed = {
            let t = s.term.lock().unwrap();
            let scr = t.parser.screen();
            (0..30).any(|r| (0..120).any(|c| scr.cell(r, c).is_some_and(|x| x.inverse())))
        };
        check(&format!("{label}: selection/tab still visible via reverse video"), reversed, || "no inverse cells".into());
        s.send("q");
        s.exited(5);
    }

    // ---------- scenario 4: 256-color + 16-color from config ----------
    let unique = |mut s: Session, label: &str, want: &str| {
        s.wait_for("AgentTerm v", 20);
        s.settle();
        let (idx, rgb) = {
            let t = s.term.lock().unwrap();
            let scr = t.parser.screen();
            let (mut idx, mut rgb) = (0, 0);
            for r in 0..30 {
                for c in 0..120 {
                    if let Some(cell) = scr.cell(r, c) {
                        for col in [cell.fgcolor(), cell.bgcolor()] {
                            match col {
                                vt100::Color::Idx(i) if i >= 16 => idx += 1,
                                vt100::Color::Rgb(..) => rgb += 1,
                                _ => {}
                            }
                        }
                    }
                }
            }
            (idx, rgb)
        };
        let ok = if want == "256" { idx > 0 && rgb == 0 } else { idx == 0 && rgb == 0 };
        check(&format!("{label}: color depth"), ok, || format!("idx256={idx} rgb={rgb}"));
        s.send("q");
        s.exited(5);
    };
    let cfg_dir = std::path::Path::new(&home);
    std::fs::create_dir_all(cfg_dir).unwrap();
    write_config(&tmp, "", "[ui]\ncolor_mode = \"ansi256\"\n");
    unique(start(&exe, &home, &[], 120, 30, &[]), "config color_mode=ansi256", "256");
    unique(start(&exe, &home, &[], 120, 30, &[("NO_COLOR", "1")]), "explicit ansi256 beats NO_COLOR", "256");
    write_config(&tmp, "", "[ui]\ncolor_mode = \"ansi16\"\n");
    unique(start(&exe, &home, &[], 120, 30, &[]), "config color_mode=ansi16", "16");

    // ---------- scenario 5: theme persists across restart ----------
    write_config(&tmp, "# keep me\nmetadata_only = false\n", "");
    let mut s = start(&exe, &home, &[], 120, 30, &[]);
    s.wait_for("AgentTerm v", 20);
    s.settle();
    s.send("t");
    s.wait_for("Color mode:", 3);
    s.send("3"); // Dracula
    s.settle();
    s.send("\r");
    s.settle();
    let saved = std::fs::read_to_string(cfg_dir.join("config.toml")).unwrap();
    check("theme saved without clobbering config", saved.contains("# keep me") && saved.contains("theme = \"dracula\""), || saved.clone());
    s.send("q");
    s.exited(5);
    let s = start(&exe, &home, &[], 120, 30, &[]);
    s.wait_for("AgentTerm v", 20);
    s.settle();
    let bg = {
        let t = s.term.lock().unwrap();
        format!("{:?}", t.parser.screen().cell(0, 0).map(|c| c.bgcolor()))
    };
    check("restart uses saved theme (Dracula header bar 58,60,78)", bg.contains("58, 60, 78"), || bg.clone());
    let mut s = s;
    s.send("q");
    s.exited(5);

    // ---------- scenario 6 (v0.2): live sync, Active/Workspaces views, workspace persistence ----------
    write_config(&tmp, "", "");
    let mut s = start(&exe, &home, &[], 160, 40, &[]);
    s.wait_for("AgentTerm v", 20);
    check("fixture: 6 Codex sessions indexed", s.wait_for("Codex 6", 15), || s.screen());
    check("sync indicator shows Live", s.wait_for("Live", 10), || s.screen().lines().next().unwrap_or("").to_string());
    add_codex_session(&tmp, 100, "live added session");
    check("live sync: a new history file appears without refresh", s.wait_for("Codex 7", 20), || s.screen().lines().next().unwrap_or("").to_string());
    s.send("P");
    check("P pauses live sync (text indicator)", s.wait_for("Paused", 5), || s.screen().lines().next().unwrap_or("").to_string());
    add_codex_session(&tmp, 101, "added while paused");
    std::thread::sleep(Duration::from_millis(1800));
    check("paused: nothing indexed while paused", s.screen().contains("Codex 7") && !s.screen().contains("Codex 8"), || s.screen().lines().next().unwrap_or("").to_string());
    s.send("P");
    check("resume catches up", s.wait_for("Codex 8", 20), || s.screen().lines().next().unwrap_or("").to_string());
    s.send("6");
    check("key 6 opens Active sessions", s.wait_for("ACTIVE SESSIONS (", 5), || s.screen());
    s.send("7");
    check("key 7 opens Workspaces", s.wait_for("WORKSPACES (0)", 5), || s.screen());
    s.send("n");
    check("n opens the workspace editor", s.wait_for("New workspace", 5), || s.screen());
    s.send("s");
    check("workspace saved", s.wait_for("Workspace saved", 5) || s.wait_for("WORKSPACES (1)", 5), || s.screen());
    s.resize(60, 16);
    s.settle();
    check("workspaces render in a compact viewport", s.screen().contains("WORKSPACES (1)"), || s.screen());
    s.send("q");
    s.exited(5);
    let mut s = start(&exe, &home, &[], 120, 30, &[]);
    s.wait_for("AgentTerm v", 20);
    s.send("7");
    check("saved workspace restored after restart", s.wait_for("WORKSPACES (1)", 5), || s.screen());
    s.send("q");
    s.exited(5);

    // ---------- scenario 7 (v0.3): dashboard, command palette, settings, export dialog ----------
    write_config(&tmp, "", "");
    let mut s = start(&exe, &home, &[], 140, 40, &[]);
    s.wait_for("AgentTerm v", 20);
    check("fixture indexed for v0.3 scenario", s.wait_for("Codex ", 15), || s.screen());
    s.send("8");
    check("key 8 opens the Dashboard", s.wait_for("Quick actions", 5), || s.screen());
    check("dashboard lists recent sessions and sync status", s.wait_for("Recent sessions", 8) && s.screen().contains("Sync:"), || s.screen());
    s.send("\x10");
    check("Ctrl+P opens the command palette", s.wait_for("Command palette", 5), || s.screen());
    s.send("settings");
    s.settle();
    check("palette filters as you type", s.screen().contains("Open settings") && !s.screen().contains("Quit AgentTerm"), || s.screen());
    s.send("\r");
    check("palette action opens Settings", s.wait_for("Launch destination", 5), || s.screen());
    for _ in 0..6 {
        s.send("j");
    }
    s.send("\x1b[C");
    check("a setting is saved and applied", s.wait_for("saved and applied", 5), || s.screen());
    s.resize(60, 16);
    s.settle();
    check("settings render in a compact viewport", s.screen().contains("Settings"), || s.screen());
    s.send("\x1b");
    s.settle();
    s.resize(140, 40);
    s.send("1");
    s.settle();
    s.send("\x10");
    s.send("export");
    s.send("\r");
    check("export dialog shows the confidentiality warning", s.wait_for("secrets", 5), || s.screen());
    s.send("\x1b");
    s.send("q");
    s.exited(5);

    // ---------- scenario: mouse-first interaction through ConPTY (real binary, SGR mouse sequences) ----------
    {
        // 1-based (row, col) of the first occurrence of `needle` on the current screen.
        fn find(s: &Session, needle: &str) -> Option<(usize, usize)> {
            s.screen().lines().enumerate().find_map(|(r, l)| l.find(needle).map(|b| (r + 1, l[..b].chars().count() + 1)))
        }
        // SGR press + release of `button` (0 left, 2 right; +4 shift, +16 ctrl) at a 1-based cell.
        fn click(s: &mut Session, button: u8, row: usize, col: usize) {
            s.send(&format!("[<{button};{col};{row}M[<{button};{col};{row}m"));
            std::thread::sleep(Duration::from_millis(250));
        }
        let mut s = start(&exe, &home, &[], 140, 40, &[]);
        s.wait_for("AgentTerm v", 20);
        std::thread::sleep(Duration::from_secs(3));
        s.send("1");
        s.settle();
        check("mouse: toolbar is visible with real buttons", s.wait_for("[Clean All]", 3) && s.screen().contains("[Select]"), || s.screen());
        let files_before = std::fs::read_dir(tmp.join("codex/sessions/2026/12")).map(|d| d.count()).unwrap_or(0);
        let first = find(&s, "synthetic codex task");
        check("mouse: list rows are on screen", first.is_some(), || s.screen());
        if let Some((r, c)) = first {
            click(&mut s, 2, r, c + 2); // right-click
            check("mouse: right-click opens the context menu next to the row", s.wait_for("Copy session ID", 3) && s.screen().contains("Delete session"), || s.screen());
            s.send("");
            s.settle();
            check("mouse: Esc closes the menu", !s.screen().contains("Copy session ID"), || s.screen());
            click(&mut s, 2, r, c + 2);
            s.wait_for("Copy session ID", 3);
            click(&mut s, 0, 40, 1); // click outside
            check("mouse: a click outside closes the menu", !s.screen().contains("Copy session ID"), || s.screen());
            click(&mut s, 16, r, c + 2); // ctrl+click
            click(&mut s, 16, r + 2, c + 2); // rows are two lines tall
            check("mouse: ctrl+click selects several rows", s.wait_for("2 selected", 3), || s.screen());
            click(&mut s, 4, r + 6, c + 2); // shift+click: range from the anchor (row 2) to row 4
            check("mouse: shift+click extends the selection by range", s.wait_for("4 selected", 3), || s.screen());
        }
        if let Some((r, c)) = find(&s, "[Clear]") {
            click(&mut s, 0, r, c + 1);
            check("mouse: [Clear] unselects", s.wait_for("Selection cleared", 3) && !s.screen().contains("[Clear]"), || s.screen());
        }
        if let Some((r, c)) = find(&s, "[Select]") {
            click(&mut s, 0, r, c + 1);
            check("mouse: [Select] selects the visible rows", s.wait_for("selected", 3) && s.screen().contains("[Clear]"), || s.screen());
        }
        if let Some((r, c)) = find(&s, "[Delete]") {
            click(&mut s, 0, r, c + 1);
            // Files were just created, so the preview must show every one of them as protected: nothing can be deleted.
            check("mouse: [Delete] opens the preview and protects recently modified conversations", s.wait_for("Delete conversations", 3) && s.screen().contains("modified in the last 5 minutes"), || s.screen());
            s.send("");
            s.settle();
        }
        if let Some((r, c)) = find(&s, "[Clean All]") {
            click(&mut s, 0, r, c + 1);
            check("mouse: [Clean All] opens History cleanup with the options", s.wait_for("History cleanup", 3) && s.screen().contains("COMPLETE cleanup"), || s.screen());
            s.send("p");
            check("mouse/keys: the preview is prepared on the worker and nothing recent can be deleted", s.wait_for("Delete conversations", 8) && s.screen().contains("Skipped for safety"), || s.screen());
            s.send("");
            s.settle();
        }
        // v0.6.0 history scope controls: global by default, each button toggles and shows its state.
        check("scope: the default is global (all projects, all statuses, newest update first)", s.screen().contains("[All projects]") && s.screen().contains("[All statuses]") && s.screen().contains("[Sort: updated]"), || s.screen());
        for (from, to, what) in [("[All projects]", "[This folder]", "folder scope"), ("[All statuses]", "[Non-archived]", "archive status"), ("[Sort: updated]", "[Sort: created]", "sort order")] {
            if let Some((r, c)) = find(&s, from) {
                click(&mut s, 0, r, c + 1);
                check(&format!("scope: clicking {from} switches the {what}"), s.wait_for(to, 3), || s.screen());
            } else {
                check(&format!("scope: {from} is on screen"), false, || s.screen());
            }
        }
        check("scope: active filters are announced next to the search box", s.screen().contains("[folder,non-archived,created]"), || s.screen());
        for key in ["C", "B", "B", "O"] {
            s.send(key);
            s.settle();
        }
        check("scope: keys C, B, B, O return to the global default", s.wait_for("[All projects]", 3) && s.screen().contains("[All statuses]") && s.screen().contains("[Sort: updated]"), || s.screen());
        // v0.6.1 recovery dialog: reachable by mouse and by key; the synthetic home has an empty trash.
        // Right-click on an empty spot of the session list: the context menu offers recovery (the toolbar button
        // is the first one dropped on crowded toolbars).
        click(&mut s, 2, 32, 20);
        check("recover: the right-click menu offers 'Recover deleted conversations'", s.wait_for("Recover deleted conversations", 3), || s.screen());
        if let Some((r, c)) = find(&s, "Recover deleted conversations") {
            click(&mut s, 0, r, c + 2);
            check("recover: choosing it opens the dialog (empty trash is explained)", s.wait_for("Nothing to recover", 3), || s.screen());
        }
        s.send("");
        s.settle();
        s.send("U");
        check("recover: key U opens it and Esc closes it", s.wait_for("Nothing to recover", 3), || s.screen());
        s.send("");
        s.settle();
        check("recover: the history is back after closing", s.wait_for("[All projects]", 3), || s.screen());
        let files = std::fs::read_dir(tmp.join("codex/sessions/2026/12")).map(|d| d.count()).unwrap_or(0);
        check("mouse: no conversation file was removed", files == files_before && files_before >= 6, || format!("{files} files, {files_before} before"));
        s.send("q");
        s.exited(5);
    }

    // Terminal restoration: alt screen, mouse capture and cursor are restored on every exit path.
    let restored = |label: &str, s: &mut Session, expect_marker: bool| {
        let exited = s.exited(15);
        std::thread::sleep(Duration::from_millis(400));
        let raw = String::from_utf8_lossy(&s.term.lock().unwrap().raw).to_string();
        let last = |needle: &str| raw.rfind(needle);
        let alt_ok = matches!((last("\x1b[?1049h"), last("\x1b[?1049l")), (Some(e), Some(l)) if l > e);
        let mouse_ok = matches!((last("\x1b[?1003;1006h"), last("\x1b[?1003;1006l")), (Some(e), Some(l)) if l > e);
        let cursor_ok = last("\x1b[?25h").is_some();
        check(&format!("{label}: process exited"), exited, || raw.clone());
        check(&format!("{label}: alternate screen left"), alt_ok, || format!("{raw:?}"));
        check(&format!("{label}: mouse capture disabled"), mouse_ok, || format!("{raw:?}"));
        check(&format!("{label}: cursor shown"), cursor_ok, || format!("{raw:?}"));
        if expect_marker {
            check(&format!("{label}: raw mode off afterwards"), raw.contains("raw_mode_after=false"), || raw.clone());
        }
    };
    for mode in ["ok", "error", "panic", "render-panic"] {
        let mut s = start(&exe, &home, &["__selftest", mode], 100, 30, &[]);
        restored(&format!("selftest {mode}"), &mut s, true);
    }
    let mut s = start(&exe, &home, &[], 120, 30, &[]);
    s.wait_for("AgentTerm v", 20);
    s.send("q");
    restored("normal exit (q)", &mut s, false);
    let mut s = start(&exe, &home, &[], 120, 30, &[]);
    s.wait_for("AgentTerm v", 20);
    s.send("\x03");
    restored("Ctrl+C", &mut s, false);

    let f = FAILS.load(std::sync::atomic::Ordering::SeqCst);
    println!("\n{f} failure(s)");
    let _ = std::fs::remove_dir_all(&tmp);
    std::process::exit(if f == 0 { 0 } else { 1 });
}

/// `top` holds top-level keys (they must precede every table); `tables` holds extra tables.
fn write_config(home: &std::path::Path, top: &str, tables: &str) {
    let codex = home.join("codex").to_string_lossy().replace('\\', "/");
    let claude = home.join("claude").to_string_lossy().replace('\\', "/");
    let text = format!("{top}[agents.codex]
home = '{codex}'
[agents.claude]
home = '{claude}'
{tables}");
    std::fs::write(home.join("config.toml"), text).unwrap();
}

fn add_codex_session(home: &std::path::Path, n: usize, text: &str) {
    let cwd = home.join("proj").to_string_lossy().replace('\\', "\\\\");
    let id = format!("00000000-0000-4000-8000-{n:012}");
    let body = format!(
        "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":\"{cwd}\",\"timestamp\":\"2026-12-01T10:00:00Z\"}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"{text} {n}\"}}]}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":\"ok\"}}]}}}}\n"
    );
    let dir = home.join("codex").join("sessions").join("2026").join("12");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("rollout-x-{id}.jsonl")), body).unwrap();
}

/// Synthetic histories: 6 Codex sessions and 1 Claude session, all fictional.
fn write_fixture(home: &std::path::Path) {
    std::fs::create_dir_all(home.join("proj")).unwrap();
    for n in 0..6 {
        add_codex_session(home, n, "synthetic codex task");
    }
    let cwd = home.join("proj").to_string_lossy().replace('\\', "\\\\");
    let dir = home.join("claude").join("projects").join("p");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("aaaaaaaa-0000-4000-8000-000000000001.jsonl"),
        format!("{{\"type\":\"user\",\"cwd\":\"{cwd}\",\"message\":{{\"role\":\"user\",\"content\":\"synthetic claude question\"}}}}\n"),
    )
    .unwrap();
    write_config(home, "", "");
}
