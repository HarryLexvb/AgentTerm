//! Recovery of conversations that `deletion` moved to AgentTerm's quarantine (`<data dir>/trash/<batch>/`).
//!
//! The quarantine manifest (`manifest.jsonl`) records where each file came from. Restoring is the exact reverse of
//! the deletion pipeline's safety rules: the quarantined file must be a regular, non-link file inside the trash; the
//! destination must be below a root owned by a registered adapter that manages that agent's files, must not exist
//! (nothing is ever overwritten) and is created with `create_new`; the file identity (size) is compared between
//! preview and execution; and the index is reconciled afterwards by the caller. Nothing here is automatic.
use crate::agents::{AgentAdapter, Capability};
use crate::deletion::{is_link, strip_verbatim};
use crate::domain::AgentId;
use serde::Deserialize;
use std::io::{BufRead, Read, Write};
use std::path::{Component, Path, PathBuf};

const MAX_BATCHES: usize = 200;
const MAX_RECORDS: usize = 5_000;
const MAX_LINE: usize = 16 << 10;

#[derive(Deserialize)]
struct Line {
    original: String,
    quarantined: String,
    internal_id: String,
    agent: String,
    profile: Option<String>,
    at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// Batch directory name (the deletion time in seconds).
    pub batch: String,
    pub quarantined: PathBuf,
    pub original: PathBuf,
    pub internal_id: String,
    pub agent: String,
    pub profile: Option<String>,
    pub at: i64,
    pub size: u64,
}

/// Why a record cannot be restored (shown to the user; never retried silently).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    UnknownAgent,
    /// The adapter does not manage this agent's files (no `DeleteSession`), so it never quarantined them.
    UnsupportedAgent,
    /// The quarantined copy is missing, a link, not a regular file or outside the trash.
    BadSource,
    /// The destination is relative, contains `..`, has an unexpected extension or is outside every history root.
    BadDestination,
    /// Something already exists at the original path: restoring never overwrites.
    Exists,
    Changed,
    Io(String),
}

impl Block {
    pub fn describe(&self) -> String {
        match self {
            Block::UnknownAgent => "the agent is not registered".into(),
            Block::UnsupportedAgent => "this agent's files are not managed by AgentTerm".into(),
            Block::BadSource => "the quarantined copy is missing or not a regular file inside the trash".into(),
            Block::BadDestination => "the original location is not inside a history root of this agent".into(),
            Block::Exists => "a file already exists at the original location (never overwritten)".into(),
            Block::Changed => "the quarantined file changed since the preview".into(),
            Block::Io(e) => format!("could not restore: {e}"),
        }
    }
}

/// Recoverable records, newest batch first. Records whose quarantined file no longer exists (already restored or
/// purged), unreadable manifests and malformed lines are skipped; the scan is bounded.
pub fn list(trash: &Path) -> Vec<Record> {
    let Ok(rd) = std::fs::read_dir(trash) else { return Vec::new() };
    let mut batches: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .collect();
    batches.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| b.0.cmp(&a.0)));
    batches.truncate(MAX_BATCHES);
    let mut out = Vec::new();
    for (name, dir) in batches {
        let Ok(f) = std::fs::File::open(dir.join("manifest.jsonl")) else { continue };
        for line in std::io::BufReader::new(f.take(8 << 20)).lines().map_while(Result::ok) {
            if line.len() > MAX_LINE || out.len() >= MAX_RECORDS {
                continue;
            }
            let Ok(l) = serde_json::from_str::<Line>(&line) else { continue };
            let q = PathBuf::from(&l.quarantined);
            let Ok(md) = std::fs::symlink_metadata(&q) else { continue };
            if !md.is_file() {
                continue;
            }
            out.push(Record {
                batch: name.clone(),
                quarantined: q,
                original: PathBuf::from(l.original),
                internal_id: l.internal_id,
                agent: l.agent,
                profile: l.profile,
                at: l.at,
                size: md.len(),
            });
        }
    }
    out
}

fn conversation_name(adapter: &dyn AgentAdapter, p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("jsonl")) || (adapter.reads_zstd() && crate::agents::jsonl::is_zst(p))
}

/// The record's adapter, or the reason there is none.
fn adapter_of<'a>(adapters: &'a [Box<dyn AgentAdapter>], r: &Record) -> Result<&'a dyn AgentAdapter, Block> {
    let id = AgentId::parse(&r.agent).ok_or(Block::UnknownAgent)?;
    let a = crate::agents::adapter_for(adapters, id).ok_or(Block::UnknownAgent)?;
    if a.capabilities().contains(&Capability::DeleteSession) { Ok(a) } else { Err(Block::UnsupportedAgent) }
}

/// Checks everything that can be checked without writing; returns the identity (size) the restore will compare.
pub fn validate(r: &Record, trash: &Path, adapters: &[Box<dyn AgentAdapter>]) -> Result<u64, Block> {
    let adapter = adapter_of(adapters, r)?;
    // Source: a regular, non-link file whose canonical path is inside the canonical trash.
    let md = std::fs::symlink_metadata(&r.quarantined).map_err(|_| Block::BadSource)?;
    if is_link(&md) || !md.is_file() {
        return Err(Block::BadSource);
    }
    let canon_src = strip_verbatim(&std::fs::canonicalize(&r.quarantined).map_err(|_| Block::BadSource)?);
    let canon_trash = strip_verbatim(&std::fs::canonicalize(trash).map_err(|_| Block::BadSource)?);
    if !canon_src.starts_with(&canon_trash) || canon_src == canon_trash {
        return Err(Block::BadSource);
    }
    // Destination: absolute, plain components, a conversation file name, below an adapter-owned root.
    let dest = &r.original;
    if !dest.is_absolute()
        || dest.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        || !conversation_name(adapter, dest)
    {
        return Err(Block::BadDestination);
    }
    let mut ancestor = dest.parent().ok_or(Block::BadDestination)?;
    while std::fs::symlink_metadata(ancestor).is_err() {
        ancestor = ancestor.parent().ok_or(Block::BadDestination)?;
    }
    let canon_anc = strip_verbatim(&std::fs::canonicalize(ancestor).map_err(|_| Block::BadDestination)?);
    let in_root = adapter
        .storage_roots()
        .iter()
        .any(|root| std::fs::canonicalize(&root.path).map(|c| strip_verbatim(&c)).is_ok_and(|c| canon_anc.starts_with(&c)));
    if !in_root {
        return Err(Block::BadDestination);
    }
    // Any link on the existing part of the destination path would redirect the write.
    if std::fs::symlink_metadata(ancestor).is_ok_and(|m| is_link(&m)) {
        return Err(Block::BadDestination);
    }
    if std::fs::symlink_metadata(dest).is_ok() {
        return Err(Block::Exists);
    }
    Ok(md.len())
}

/// Restores one record. `expected_size` is the identity returned by [`validate`] at preview time.
/// The destination is created with `create_new`, so an existing file is never replaced even by a race.
pub fn restore(r: &Record, trash: &Path, adapters: &[Box<dyn AgentAdapter>], expected_size: u64) -> Result<(), Block> {
    let size = validate(r, trash, adapters)?;
    if size != expected_size {
        return Err(Block::Changed);
    }
    let io = |e: std::io::Error| Block::Io(e.to_string());
    if let Some(parent) = r.original.parent() {
        std::fs::create_dir_all(parent).map_err(io)?;
    }
    let mut dst = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&r.original)
        .map_err(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { Block::Exists } else { io(e) })?;
    let result = (|| -> std::io::Result<()> {
        let mut src = std::fs::File::open(&r.quarantined)?;
        let copied = std::io::copy(&mut src, &mut dst)?;
        dst.flush()?;
        if copied != size {
            return Err(std::io::Error::other("the restored copy does not match the quarantined file"));
        }
        Ok(())
    })();
    drop(dst);
    match result {
        Ok(()) => std::fs::remove_file(&r.quarantined).map_err(io),
        Err(e) => {
            let _ = std::fs::remove_file(&r.original); // our own partial file, created just above with create_new
            Err(io(e))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_skips_garbage_and_missing_files() {
        let d = tempfile::tempdir().unwrap();
        let batch = d.path().join("100");
        std::fs::create_dir_all(batch.join("codex")).unwrap();
        let q = batch.join("codex/0000-a.jsonl");
        std::fs::write(&q, "x").unwrap();
        let line = |p: &Path| {
            format!(
                "{{\"original\":\"C:/x/a.jsonl\",\"quarantined\":{:?},\"internal_id\":\"i\",\"agent\":\"codex\",\"profile\":null,\"at\":5}}",
                p.to_string_lossy()
            )
        };
        std::fs::write(batch.join("manifest.jsonl"), format!("garbage\n{}\n{}\n", line(&q), line(&batch.join("codex/gone.jsonl"))))
            .unwrap();
        let v = list(d.path());
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].batch.as_str(), v[0].size, v[0].at), ("100", 1, 5));
        assert!(list(&d.path().join("nope")).is_empty());
    }
}
