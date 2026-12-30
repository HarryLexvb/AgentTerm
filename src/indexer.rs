//! Incremental discovery + indexing. Original conversation files are only read.
use crate::agents::{AgentAdapter, Content, SessionFile};
use crate::config::Config;
use crate::error::Result;
use crate::storage::Store;
use std::collections::HashSet;
use std::path::PathBuf;

#[derive(Debug, Default, Clone)]
pub struct RefreshStats {
    pub scanned: usize,
    pub indexed: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub skipped_auxiliary: usize,
    /// Titles replaced by a name the agent itself recorded.
    pub titles_updated: usize,
    pub errors: Vec<String>,
    /// Paths that failed to parse (for example a file still being written) and are worth one more attempt.
    pub retry: Vec<PathBuf>,
}

const BULK_CHUNK: usize = 250;

pub fn refresh(store: &mut Store, adapters: &[Box<dyn AgentAdapter>], cfg: &Config) -> Result<RefreshStats> {
    let mut stats = RefreshStats::default();
    let known = store.known_files()?;
    let want_content = !cfg.metadata_only;
    for adapter in adapters {
        let mut files: Vec<SessionFile> = adapter.discover_sessions();
        // Newest first so a duplicated native id keeps its most recent file.
        files.sort_by_key(|f| std::cmp::Reverse(f.mtime_ns));
        let roots_exist = adapter.storage_roots().iter().any(|r| r.path.is_dir());
        let mut seen_paths = HashSet::new();
        let mut seen_ids = HashSet::new();
        // Commit in chunks: far fewer FTS segment writes than one commit per session, while search and the other
        // connections still see progress every BULK_CHUNK sessions.
        let mut in_bulk = false;
        let mut pending_in_chunk = 0usize;
        for file in files {
            stats.scanned += 1;
            let key = file.path.to_string_lossy().into_owned();
            if let Some(k) = known.get(&key)
                && k.size == file.size
                && k.mtime_ns == file.mtime_ns.to_string()
                && (k.content_indexed || !want_content)
            {
                if seen_ids.insert(k.internal_id.clone()) {
                    seen_paths.insert(key);
                }
                stats.unchanged += 1;
                continue;
            }
            let content = if want_content { Content::Index } else { Content::None };
            match adapter.read_session(&file, content) {
                Ok(Some(parsed)) => {
                    if !seen_ids.insert(parsed.session.internal_id.clone()) {
                        continue; // older duplicate of an already indexed session
                    }
                    if !in_bulk {
                        in_bulk = store.bulk_begin().is_ok();
                    }
                    match store.upsert(&parsed, &file, want_content) {
                        Ok(()) => {
                            stats.indexed += 1;
                            pending_in_chunk += 1;
                            if in_bulk && pending_in_chunk >= BULK_CHUNK {
                                store.bulk_end()?;
                                in_bulk = false;
                                pending_in_chunk = 0;
                            }
                            seen_paths.insert(key);
                        }
                        Err(e) => stats.errors.push(format!("{}: {e}", file.path.display())),
                    }
                }
                Ok(None) => {
                    stats.skipped_auxiliary += 1;
                    seen_paths.insert(key);
                }
                Err(e) => {
                    // Keep any previously indexed copy; one broken file never blocks the rest.
                    seen_paths.insert(key);
                    stats.errors.push(e.to_string());
                }
            }
        }
        if in_bulk {
            store.bulk_end()?;
        }
        if roots_exist {
            stats.removed += store.purge_unseen(adapter.kind(), &seen_paths)?;
        }
        // Names the agent recorded itself (renames) can change without its conversation file changing.
        stats.titles_updated += store.apply_native_titles(adapter.kind(), &adapter.native_titles())?;
        // Logical conversation times come from the agent's own records, not from file maintenance.
        store.apply_native_times(adapter.kind(), &adapter.native_times())?;
    }
    Ok(stats)
}

/// Upper bound on files examined for one directory event (a flood falls back to a full refresh in the caller).
pub const MAX_EXPANDED_FILES: usize = 20_000;

/// Indexes only the given changed paths. Files are re-read when their size or mtime differs from the index,
/// directories are expanded (bounded, links not followed), and paths that no longer exist are removed.
/// No directory outside the changed paths is scanned.
pub fn refresh_paths(store: &mut Store, adapters: &[Box<dyn AgentAdapter>], cfg: &Config, paths: &[PathBuf]) -> Result<RefreshStats> {
    let mut stats = RefreshStats::default();
    let want_content = !cfg.metadata_only;
    let mut files: Vec<PathBuf> = Vec::new();
    for p in paths.iter().map(|p| p.components().collect::<PathBuf>()) {
        let p = &p;
        match std::fs::symlink_metadata(p) {
            Ok(md) if md.file_type().is_symlink() => {}
            Ok(md) if md.is_dir() => {
                let mut found = Vec::new();
                crate::agents::walk_sessions(p, 5, adapters.iter().any(|a| a.reads_zstd()), &mut found);
                found.truncate(MAX_EXPANDED_FILES);
                files.extend(found);
            }
            Ok(_) => files.push(p.clone()),
            Err(_) if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("jsonl")) || crate::agents::jsonl::is_zst(p) => {
                stats.removed += store.remove_path(&p.to_string_lossy())?;
            }
            Err(_) => stats.removed += store.remove_under(&p.to_string_lossy())?,
        }
    }
    files.sort();
    files.dedup();
    let mut touched = std::collections::HashSet::new();
    for path in files {
        stats.scanned += 1;
        let Some((adapter, file)) = adapters.iter().find_map(|a| a.file_for_path(&path).map(|f| (a, f))) else {
            continue;
        };
        let key = path.to_string_lossy().into_owned();
        if let Some(k) = store.known_file(&key)?
            && k.size == file.size
            && k.mtime_ns == file.mtime_ns.to_string()
            && (k.content_indexed || !want_content)
        {
            stats.unchanged += 1;
            continue;
        }
        let content = if want_content { Content::Index } else { Content::None };
        match adapter.read_session(&file, content) {
            Ok(Some(parsed)) => match store.upsert(&parsed, &file, want_content) {
                Ok(()) => {
                    stats.indexed += 1;
                    touched.insert(adapter.kind());
                }
                Err(e) => {
                    stats.errors.push(format!("{}: {e}", path.display()));
                    stats.retry.push(path);
                }
            },
            Ok(None) => {
                stats.skipped_auxiliary += 1;
                stats.removed += store.remove_path(&key)?;
            }
            Err(e) => {
                stats.errors.push(e.to_string());
                stats.retry.push(path);
            }
        }
    }
    // A file that changed keeps the agent's own title and conversation times (the watcher path does not run a full scan).
    if !touched.is_empty() {
        for adapter in adapters.iter().filter(|a| touched.contains(&a.kind())) {
            stats.titles_updated += store.apply_native_titles(adapter.kind(), &adapter.native_titles())?;
            store.apply_native_times(adapter.kind(), &adapter.native_times())?;
        }
    }
    Ok(stats)
}
