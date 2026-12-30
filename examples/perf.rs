//! Validated index/search benchmark on synthetic data:
//! `cargo run --release --example perf -- 100 2500 10000`.
//!
//! Every scenario asserts the exact number of discovered files, indexed sessions, skipped/rejected records, indexed
//! messages and search hits, and aborts if any record is silently omitted. Datasets use compact and spaced JSON.
use agentterm::agents::build_adapters;
use agentterm::config::Config;
use agentterm::domain::AgentId;
use agentterm::indexer;
use agentterm::platform::AppPaths;
use agentterm::storage::{Filter, Store};
use std::path::Path;
use std::time::{Duration, Instant};

const MSGS: usize = 4;
const WORDS: [&str; 12] =
    ["parser", "refactor", "database", "terminal", "latency", "windows", "session", "index", "render", "search", "update", "fix"];

#[repr(C)]
struct Counters {
    cb: u32,
    page_faults: u32,
    peak_working_set: usize,
    rest: [usize; 8],
}
#[cfg(windows)]
unsafe extern "system" {
    fn GetCurrentProcess() -> isize;
    fn K32GetProcessMemoryInfo(h: isize, c: *mut Counters, cb: u32) -> i32;
}
fn peak_mb() -> f64 {
    #[cfg(windows)]
    unsafe {
        let mut c = Counters { cb: std::mem::size_of::<Counters>() as u32, page_faults: 0, peak_working_set: 0, rest: [0; 8] };
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) != 0 {
            return c.peak_working_set as f64 / 1048576.0;
        }
    }
    0.0
}

fn pct(mut v: Vec<Duration>) -> (f64, f64) {
    v.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    (ms(v[v.len() / 2]), ms(v[((v.len() as f64 * 0.95) as usize).min(v.len() - 1)]))
}

fn text(i: usize, m: usize) -> String {
    let (a, b) = (WORDS[(i + m) % 12], WORDS[(i / 7 + m) % 12]);
    format!(
        "zzcommon {a} the {b} module {i} message {m} and the {a} tradeoffs{}",
        if m == 0 && i.is_multiple_of(100) { format!(" uniq{i}x") } else { String::new() }
    )
}

fn codex_file(root: &Path, i: usize, spaced: bool) {
    let id = format!("00000000-0000-4000-8000-{i:012}");
    let cwd = format!("C:/bench/p{}", i % 40);
    let mut recs = vec![serde_json::json!({"type":"session_meta","payload":{"id":id,"cwd":cwd,"timestamp":"2026-12-01T10:00:00Z"}})];
    for m in 0..MSGS {
        let (role, ty) = if m % 2 == 0 { ("user", "input_text") } else { ("assistant", "output_text") };
        recs.push(
            serde_json::json!({"type":"response_item","payload":{"type":"message","role":role,"content":[{"type":ty,"text":text(i, m)}]}}),
        );
    }
    write(&root.join(format!("sessions/2026/12/rollout-x-{id}.jsonl")), &recs, spaced);
}

fn claude_file(root: &Path, i: usize, spaced: bool) {
    let id = format!("aaaaaaaa-0000-4000-8000-{i:012}");
    let cwd = format!("C:/bench/p{}", i % 40);
    let mut recs = Vec::new();
    for m in 0..MSGS {
        recs.push(if m % 2 == 0 {
            serde_json::json!({"type":"user","cwd":cwd,"timestamp":"2026-12-01T10:00:00Z","message":{"role":"user","content":text(i, m)}})
        } else {
            serde_json::json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":text(i, m)}]}})
        });
    }
    write(&root.join(format!("projects/p{}/{id}.jsonl", i % 25)), &recs, spaced);
}

fn write(path: &Path, recs: &[serde_json::Value], spaced: bool) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let body: Vec<String> = recs
        .iter()
        .map(|r| if spaced { serde_json::to_string_pretty(r).unwrap().replace('\n', " ") } else { serde_json::to_string(r).unwrap() })
        .collect();
    std::fs::write(path, body.join("\n") + "\n").unwrap();
}

struct Scenario {
    name: &'static str,
    codex: usize,
    claude: usize,
}

fn expect(label: &str, got: usize, want: usize) {
    if got != want {
        eprintln!("BENCHMARK INVALID: {label}: expected {want}, got {got}");
        std::process::exit(1);
    }
}

fn run(n: usize, sc: &Scenario) {
    let tmp = tempfile::tempdir().unwrap();
    let (ch, cl) = (tmp.path().join("codex"), tmp.path().join("claude"));
    std::fs::create_dir_all(&ch).unwrap();
    std::fs::create_dir_all(&cl).unwrap();
    for i in 0..sc.codex {
        codex_file(&ch, i, i % 2 == 1);
    }
    for i in 0..sc.claude {
        claude_file(&cl, i, i % 2 == 1);
    }
    let mut cfg = Config::default();
    cfg.agents.codex.home = Some(ch.clone());
    cfg.agents.claude.home = Some(cl.clone());
    let paths = AppPaths { config_file: tmp.path().join("c.toml"), data_dir: tmp.path().join("data") };
    std::fs::write(&paths.config_file, "metadata_only = false\n").unwrap();
    let adapters = build_adapters(&cfg);
    let total = sc.codex + sc.claude;

    let t = Instant::now();
    let _ = Config::load(&paths.config_file).unwrap();
    let cfg_load = t.elapsed();
    let mut store = Store::open(&paths).unwrap();
    let t = Instant::now();
    let st = indexer::refresh(&mut store, &adapters, &cfg).unwrap();
    let cold = t.elapsed();
    expect("scanned files", st.scanned, total);
    expect("indexed sessions", st.indexed, total);
    expect("skipped auxiliary records", st.skipped_auxiliary, 0);
    expect("errors", st.errors.len(), 0);
    expect("sessions in index", store.counts().unwrap().0 + store.counts().unwrap().1, total);
    expect("indexed messages", store.indexed_message_count().unwrap(), total * MSGS);
    let all = |agent: Option<AgentId>, text: &str| Filter { agent, text: text.into(), limit: 1_000_000, ..Default::default() };
    expect("searchable sessions (common token, all agents)", store.query(&all(None, "zzcommon")).unwrap().len(), total);
    expect("searchable codex sessions", store.query(&all(Some(AgentId::CODEX), "zzcommon")).unwrap().len(), sc.codex);
    expect("searchable claude sessions", store.query(&all(Some(AgentId::CLAUDE), "zzcommon")).unwrap().len(), sc.claude);
    // Session 0 of every present agent carries the unique token.
    expect("unique-token hits", store.query(&all(None, "uniq0x")).unwrap().len(), usize::from(sc.codex > 0) + usize::from(sc.claude > 0));

    // Incremental: rewrite 1% of the files (with the other serialization), expect exactly those re-indexed.
    let touched = (total / 100).max(1);
    let rewritten = touched;
    for i in 0..touched {
        if sc.codex > 0 {
            codex_file(&ch, i, i % 2 == 0);
        } else {
            claude_file(&cl, i, i % 2 == 0);
        }
    }
    let t = Instant::now();
    let inc = indexer::refresh(&mut store, &adapters, &cfg).unwrap();
    let incremental = t.elapsed();
    expect("incremental re-indexed (rewritten files)", inc.indexed, rewritten);
    expect("incremental unchanged", inc.unchanged, total - rewritten);
    let t = Instant::now();
    let noop = indexer::refresh(&mut store, &adapters, &cfg).unwrap();
    let noop_t = t.elapsed();
    expect("no-op refresh re-indexed", noop.indexed, 0);
    drop(store);

    let db = std::fs::metadata(paths.index_db()).map(|m| m.len()).unwrap_or(0) as f64 / 1048576.0;
    let store = Store::open(&paths).unwrap();
    println!(
        "== {n}: {} ({} codex + {} claude, MIXED compact/spaced) ==\n  validated: {total} files discovered, {total} sessions indexed, {} messages searchable, 0 skipped, 0 errors, search hits exact",
        sc.name,
        sc.codex,
        sc.claude,
        total * MSGS
    );
    println!(
        "  config load {:.1} ms · cold index {:.0} ms · incremental ({rewritten} files) {:.0} ms · no-op {:.0} ms · index {db:.1} MB · peak RSS so far {:.0} MB",
        cfg_load.as_secs_f64() * 1e3,
        cold.as_secs_f64() * 1e3,
        incremental.as_secs_f64() * 1e3,
        noop_t.as_secs_f64() * 1e3,
        peak_mb()
    );
    let bench = |label: &str, f: &Filter| {
        let mut v = Vec::new();
        let first = store.query(f).unwrap().len();
        for _ in 0..30 {
            let t = Instant::now();
            std::hint::black_box(store.query(f).unwrap());
            v.push(t.elapsed());
        }
        let (m, p) = pct(v);
        println!("  search {label:<20} hits={first:<5} warm median {m:>7.2} ms  p95 {p:>7.2} ms");
    };
    let l = |text: &str| Filter { text: text.into(), limit: 500, ..Default::default() };
    bench("list", &Filter { limit: 500, ..Default::default() });
    bench("common token", &l("zzcommon"));
    bench("metadata word", &l("parser"));
    bench("two words", &l("refactor database"));
    bench("unique token", &l("uniq0x"));
    bench("no match", &l("zzzznomatch"));
}

fn main() {
    let sizes: Vec<usize> = std::env::args().skip(1).filter_map(|a| a.parse().ok()).collect();
    let sizes = if sizes.is_empty() { vec![100, 2500, 10_000] } else { sizes };
    for n in sizes {
        run(n, &Scenario { name: "codex only", codex: n, claude: 0 });
        run(n, &Scenario { name: "claude only", codex: 0, claude: n });
        run(n, &Scenario { name: "both", codex: n / 2, claude: n - n / 2 });
    }
}
