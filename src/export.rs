//! Optional local export of one conversation (txt / md / json).
//!
//! Only sanitized, user-visible messages are written: whatever the adapter exposes through
//! `read_conversation` (hidden reasoning and tool payloads are never collected). Nothing is uploaded,
//! the destination must be explicit and must not exist, and output is streamed through a `BufWriter`.

use crate::agents::{AgentAdapter, adapter_for};
use crate::domain::{Message, Role, Session};
use crate::error::{Error, Result};
use std::fs::OpenOptions;
use std::io::{BufWriter, Write};
use std::path::Path;

pub const CONFIDENTIALITY_WARNING: &str =
    "Exported conversations may contain private code, paths and secrets you pasted into the chat. Store and share the file with care.";

/// Upper bound on exported messages (the adapters already bound per-message and per-session text).
const MAX_MESSAGES: usize = 100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Text,
    Markdown,
    Json,
}

impl Format {
    pub fn parse(s: &str) -> Result<Format> {
        match s.to_ascii_lowercase().as_str() {
            "txt" | "text" => Ok(Format::Text),
            "md" | "markdown" => Ok(Format::Markdown),
            "json" => Ok(Format::Json),
            other => Err(Error::Invalid(format!("unknown export format '{other}' (use txt, md or json)"))),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct ExportStats {
    pub messages: usize,
    pub bytes: u64,
}

/// Validate the destination without touching it. Returns a human-readable refusal.
pub fn check_destination(dest: &Path) -> Result<()> {
    if dest.as_os_str().is_empty() {
        return Err(Error::Invalid("an explicit destination file is required".into()));
    }
    if dest.is_dir() {
        return Err(Error::Invalid(format!("{} is a directory; give a file name", dest.display())));
    }
    if dest.exists() {
        return Err(Error::Invalid(format!("{} already exists; exports never overwrite files", dest.display())));
    }
    match dest.parent() {
        Some(p) if !p.as_os_str().is_empty() && !p.is_dir() => Err(Error::Invalid(format!("the folder {} does not exist", p.display()))),
        _ => Ok(()),
    }
}

/// Export a session read through its adapter. Refused in metadata-only mode.
pub fn export_session(
    adapters: &[Box<dyn AgentAdapter>],
    session: &Session,
    format: Format,
    dest: &Path,
    metadata_only: bool,
) -> Result<ExportStats> {
    if metadata_only {
        return Err(Error::Invalid("metadata_only is enabled: message text is never read, so nothing can be exported".into()));
    }
    let adapter = adapter_for(adapters, session.agent).ok_or(Error::AgentMissing(session.agent.label()))?;
    let messages = adapter.read_conversation(session, MAX_MESSAGES)?;
    write_export(session, &messages, format, dest)
}

/// Write already-read messages. `create_new` makes overwriting impossible even under a race.
pub fn write_export(session: &Session, messages: &[Message], format: Format, dest: &Path) -> Result<ExportStats> {
    check_destination(dest)?;
    let file =
        OpenOptions::new().write(true).create_new(true).open(dest).map_err(crate::error::io_err(format!("creating {}", dest.display())))?;
    let mut w = Counting { inner: BufWriter::new(file), bytes: 0 };
    let res = write_to(&mut w, session, messages, format).and_then(|()| w.inner.flush());
    match res {
        Ok(()) => Ok(ExportStats { messages: messages.len(), bytes: w.bytes }),
        Err(e) => {
            drop(w);
            let _ = std::fs::remove_file(dest); // our own partial file only: it was created by this call
            Err(Error::Io { context: format!("writing {}", dest.display()), source: e })
        }
    }
}

struct Counting<W: Write> {
    inner: W,
    bytes: u64,
}

impl<W: Write> Write for Counting<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.bytes += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn header_title(s: &Session) -> String {
    crate::sanitize::one_line(s.display_title(), 200)
}

pub fn write_to<W: Write>(w: &mut W, s: &Session, msgs: &[Message], format: Format) -> std::io::Result<()> {
    match format {
        Format::Text => {
            writeln!(w, "{} session: {}", s.agent.label(), header_title(s))?;
            writeln!(w, "id: {}", s.native_id)?;
            writeln!(w, "messages: {}", msgs.len())?;
            writeln!(w, "{}", "=".repeat(60))?;
            for m in msgs {
                writeln!(w, "\n[{}]", m.role.as_str())?;
                writeln!(w, "{}", crate::sanitize::clean(&m.text, true))?;
            }
        }
        Format::Markdown => {
            writeln!(w, "# {}\n", header_title(s).replace(['\r', '\n'], " "))?;
            writeln!(w, "- agent: {}", s.agent.label())?;
            writeln!(w, "- id: `{}`", s.native_id)?;
            writeln!(w, "- messages: {}\n", msgs.len())?;
            for m in msgs {
                let who = if m.role == Role::User { "User" } else { "Assistant" };
                let text = crate::sanitize::clean(&m.text, true);
                let fence = "`".repeat(longest_backtick_run(&text).max(2) + 1);
                writeln!(w, "## {who}\n\n{fence}text\n{text}\n{fence}\n")?;
            }
        }
        Format::Json => {
            write!(w, "{{\"agent\":")?;
            json_str(w, s.agent.as_str())?;
            write!(w, ",\"id\":")?;
            json_str(w, &s.native_id)?;
            write!(w, ",\"title\":")?;
            json_str(w, &header_title(s))?;
            write!(w, ",\"messages\":[")?;
            for (i, m) in msgs.iter().enumerate() {
                if i > 0 {
                    write!(w, ",")?;
                }
                write!(w, "{{\"role\":")?;
                json_str(w, m.role.as_str())?;
                write!(w, ",\"text\":")?;
                json_str(w, &crate::sanitize::clean(&m.text, true))?;
                write!(w, "}}")?;
            }
            writeln!(w, "]}}")?;
        }
    }
    Ok(())
}

fn longest_backtick_run(s: &str) -> usize {
    let (mut best, mut cur) = (0, 0);
    for c in s.chars() {
        if c == '`' {
            cur += 1;
            best = best.max(cur);
        } else {
            cur = 0;
        }
    }
    best
}

fn json_str<W: Write>(w: &mut W, s: &str) -> std::io::Result<()> {
    w.write_all(b"\"")?;
    for c in s.chars() {
        match c {
            '"' => w.write_all(b"\\\"")?,
            '\\' => w.write_all(b"\\\\")?,
            '\n' => w.write_all(b"\\n")?,
            '\r' => w.write_all(b"\\r")?,
            '\t' => w.write_all(b"\\t")?,
            c if (c as u32) < 0x20 => write!(w, "\\u{:04x}", c as u32)?,
            c => write!(w, "{c}")?,
        }
    }
    w.write_all(b"\"")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::AgentId;
    use std::path::PathBuf;

    fn session() -> Session {
        Session {
            internal_id: "i".into(),
            agent: AgentId::CODEX,
            native_id: "abc-1".into(),
            profile_id: None,
            title: Some("T \"quoted\"".into()),
            project_name: None,
            working_directory: None,
            source_path: PathBuf::new(),
            created_at: None,
            updated_at: 0,
            message_count: 2,
            archived: false,
            favorite: false,
            alias: None,
            tags: vec![],
            provider: None,
            model: None,
        }
    }

    fn msgs() -> Vec<Message> {
        vec![
            Message { role: Role::User, text: "say \"hi\"\nline2 \\ ``` fence".into() },
            Message { role: Role::Assistant, text: "ok\ttab".into() },
        ]
    }

    fn render(f: Format) -> String {
        let mut v = Vec::new();
        write_to(&mut v, &session(), &msgs(), f).unwrap();
        String::from_utf8(v).unwrap()
    }

    #[test]
    fn json_is_valid_and_round_trips_special_characters() {
        let v: serde_json::Value = serde_json::from_str(&render(Format::Json)).unwrap();
        assert_eq!(v["messages"][0]["text"], "say \"hi\"\nline2 \\ ``` fence");
        assert_eq!(v["messages"][1]["role"], "assistant");
        assert_eq!(v["title"], "T \"quoted\"");
    }

    #[test]
    fn markdown_fence_is_longer_than_any_backtick_run_in_the_text() {
        let md = render(Format::Markdown);
        assert!(md.contains("````text\nsay"), "{md}");
    }

    #[test]
    fn text_format_labels_roles() {
        let t = render(Format::Text);
        assert!(t.contains("[user]") && t.contains("[assistant]"));
    }

    #[test]
    fn destination_rules() {
        let d = std::env::temp_dir().join(format!("at-export-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        assert!(check_destination(Path::new("")).is_err());
        assert!(check_destination(&d).is_err(), "directory refused");
        assert!(check_destination(&d.join("no-such").join("x.txt")).is_err(), "missing parent refused");
        let f = d.join("out.json");
        write_export(&session(), &msgs(), Format::Json, &f).unwrap();
        let before = std::fs::read(&f).unwrap();
        assert!(write_export(&session(), &[], Format::Json, &f).is_err(), "never overwrites");
        assert_eq!(std::fs::read(&f).unwrap(), before);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn format_parse() {
        assert_eq!(Format::parse("MD").unwrap(), Format::Markdown);
        assert!(Format::parse("pdf").is_err());
    }
}
