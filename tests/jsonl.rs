//! JSONL equivalence: semantically identical records must index identically however they are serialized.
use agentterm::agents::{AgentAdapter, Content, SessionFile, StorageRoot, claude::ClaudeAdapter, codex::CodexAdapter};
use agentterm::config::Config;
use serde_json::{Value, json};
use std::path::Path;

fn adapters(root: &Path) -> (CodexAdapter, ClaudeAdapter) {
    let mut cfg = Config::default();
    cfg.agents.codex.home = Some(root.join("codex"));
    cfg.agents.claude.home = Some(root.join("claude"));
    (CodexAdapter::new(&cfg), ClaudeAdapter::new(&cfg).with_swap_profiles(vec![]))
}

fn file(path: &Path, root: &Path) -> SessionFile {
    SessionFile {
        path: path.to_path_buf(),
        root: StorageRoot { path: root.to_path_buf(), archived: false, profile_id: None },
        size: 1,
        mtime_ns: 1,
    }
}

/// Serializations of one logical record list: compact, pretty-spaced, reordered keys, `\u` escapes, CRLF.
fn render(records: &[Value], style: usize) -> String {
    let nl = if style == 4 { "\r\n" } else { "\n" };
    records
        .iter()
        .map(|r| match style {
            0 => serde_json::to_string(r).unwrap(),
            1 => spaced(r),
            2 => spaced_reversed(r),
            3 => serde_json::to_string(r)
                .unwrap()
                .replace("user", &format!("{0}u0075ser", char::from(0x5c_u8)))
                .replace("message", &format!("mess{0}u0061ge", char::from(0x5c_u8))),
            _ => serde_json::to_string(r).unwrap(),
        })
        .collect::<Vec<_>>()
        .join(nl)
        + nl
}

fn spaced(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            format!("{{ {} }}", m.iter().map(|(k, v)| format!("\"{k}\" :  {}", spaced(v))).collect::<Vec<_>>().join(" ,\t "))
        }
        Value::Array(a) => format!("[ {} ]", a.iter().map(spaced).collect::<Vec<_>>().join(" , ")),
        o => o.to_string(),
    }
}

fn spaced_reversed(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            format!("{{ {} }}", m.iter().rev().map(|(k, v)| format!("\"{k}\": {}", spaced_reversed(v))).collect::<Vec<_>>().join(", "))
        }
        Value::Array(a) => format!("[ {} ]", a.iter().map(spaced_reversed).collect::<Vec<_>>().join(", ")),
        o => o.to_string(),
    }
}

fn codex_records() -> Vec<Value> {
    vec![
        json!({"type":"session_meta","payload":{"id":"00000000-0000-4000-8000-000000000001","cwd":"C:/p","timestamp":"2026-12-01T10:00:00Z"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"hello 日本語 \"quoted\""}]}}),
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"answer"}]}}),
        json!({"type":"event_msg","payload":{"type":"token_count","note":"message user"}}),
    ]
}

fn claude_records() -> Vec<Value> {
    vec![
        json!({"type":"user","cwd":"C:/p","timestamp":"2026-12-01T10:00:00Z","message":{"role":"user","content":"hello 日本語 \"quoted\""}}),
        json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"answer"}]}}),
        json!({"type":"ai-title","aiTitle":"A title"}),
        json!({"type":"file-history-snapshot","note":"user assistant"}),
    ]
}

#[test]
fn every_serialization_of_supported_records_indexes_identically() {
    let tmp = tempfile::tempdir().unwrap();
    let (codex, claude) = adapters(tmp.path());
    let mut reference: [Option<(u32, Vec<String>)>; 2] = [None, None];
    for style in 0..5 {
        for (i, (name, recs)) in [
            ("rollout-x-00000000-0000-4000-8000-000000000001.jsonl", codex_records()),
            ("aaaaaaaa-0000-4000-8000-000000000001.jsonl", claude_records()),
        ]
        .into_iter()
        .enumerate()
        {
            let p = tmp.path().join(format!("s{style}-{name}"));
            // The Claude adapter derives the native id from the file stem, so keep a valid stem.
            let p = if i == 1 { tmp.path().join(format!("{style:08x}-0000-4000-8000-000000000001.jsonl")) } else { p };
            std::fs::write(&p, render(&recs, style)).unwrap();
            let adapter: &dyn AgentAdapter = if i == 0 { &codex } else { &claude };
            let parsed = adapter
                .read_session(&file(&p, tmp.path()), Content::Index)
                .unwrap()
                .unwrap_or_else(|| panic!("style {style} agent {i}: supported record skipped"));
            let got = (parsed.session.message_count, parsed.messages.iter().map(|m| m.text.clone()).collect::<Vec<_>>());
            assert_eq!(got.0, 2, "style {style} agent {i}");
            assert!(got.1.iter().any(|t| t.contains("日本語") && t.contains("\"quoted\"")), "style {style} agent {i}: {:?}", got.1);
            match &reference[i] {
                None => reference[i] = Some(got),
                Some(r) => assert_eq!(r, &got, "style {style} agent {i} differs from compact"),
            }
            assert_eq!(parsed.session.working_directory.as_deref(), Some(Path::new("C:/p")));
        }
    }
}

#[test]
fn unrelated_json_is_not_indexed_even_when_valid() {
    let tmp = tempfile::tempdir().unwrap();
    let (codex, claude) = adapters(tmp.path());
    let junk = "{ \"type\" : \"telemetry\", \"role\": \"user\", \"message\": \"user assistant\" }\n{\"a\":1}\n[1,2]\n\"user\"\n";
    let p = tmp.path().join("rollout-x-00000000-0000-4000-8000-000000000002.jsonl");
    std::fs::write(&p, junk).unwrap();
    assert!(codex.read_session(&file(&p, tmp.path()), Content::Index).unwrap().is_none());
    let q = tmp.path().join("bbbbbbbb-0000-4000-8000-000000000002.jsonl");
    std::fs::write(&q, junk).unwrap();
    assert!(claude.read_session(&file(&q, tmp.path()), Content::Index).unwrap().is_none());
}

#[test]
fn oversized_lines_are_still_skipped_without_unbounded_memory() {
    let tmp = tempfile::tempdir().unwrap();
    let (_, claude) = adapters(tmp.path());
    let big = format!("{{ \"type\" : \"user\", \"message\" : {{ \"content\" : \"{}\" }} }}\n", "x".repeat(2 << 20));
    let ok = serde_json::to_string(&claude_records()[0]).unwrap();
    let p = tmp.path().join("cccccccc-0000-4000-8000-000000000003.jsonl");
    std::fs::write(&p, format!("{big}{ok}\n")).unwrap();
    let parsed = claude.read_session(&file(&p, tmp.path()), Content::Index).unwrap().unwrap();
    assert_eq!(parsed.session.message_count, 1, "the oversized line is skipped, its neighbour is kept");
}
