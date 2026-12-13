//! Read-only directory browsing model. Nothing here writes, renames, deletes or follows links blindly: it lists
//! subdirectories on demand (bounded), detects links, and refuses navigation that would loop.
use std::path::{Path, PathBuf};

/// Most matching directories returned for one listing.
pub const MAX_ENTRIES: usize = 2000;
/// Most directory entries examined for one listing (guards against huge folders and slow network shares).
pub const MAX_SCAN: usize = 100_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryKind {
    /// "Select the folder currently shown".
    SelectHere,
    Parent,
    Dir,
    /// A symlink or junction to a directory.
    Link,
    Drive,
    Recent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub kind: EntryKind,
    pub name: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug, Default)]
pub struct Listing {
    pub entries: Vec<Entry>,
    /// More entries matched than are shown, or the scan limit was reached.
    pub truncated: bool,
    /// Why the directory could not be read (permission, vanished drive, ...). The previous directory stays current.
    pub error: Option<String>,
}

#[cfg(windows)]
fn is_hidden(md: &std::fs::Metadata, name: &str) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    md.file_attributes() & (HIDDEN | SYSTEM) != 0 || name.starts_with('.')
}

#[cfg(not(windows))]
fn is_hidden(_md: &std::fs::Metadata, name: &str) -> bool {
    name.starts_with('.')
}

/// Lists the subdirectories of `dir` matching `filter` (case-insensitive substring), directories first and sorted.
/// Files are never listed. Links are marked, not followed. Never panics on unreadable entries.
pub fn list_dir(dir: &Path, filter: &str, show_hidden: bool) -> Listing {
    let mut out = Listing::default();
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            out.error = Some(format!("{}: {e}", dir.display()));
            return out;
        }
    };
    let needle = filter.trim().to_lowercase();
    let mut dirs: Vec<Entry> = Vec::new();
    for (scanned, entry) in rd.enumerate() {
        if scanned >= MAX_SCAN {
            out.truncated = true;
            break;
        }
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        if !needle.is_empty() && !name.to_lowercase().contains(&needle) {
            continue;
        }
        // `symlink_metadata` never follows the link, so a broken or looping link cannot stall the listing.
        let Ok(lmd) = entry.path().symlink_metadata() else { continue };
        if !show_hidden && is_hidden(&lmd, &name) {
            continue;
        }
        let ft = lmd.file_type();
        let is_link = ft.is_symlink() || is_reparse(&lmd);
        let is_dir = if is_link { entry.path().metadata().is_ok_and(|m| m.is_dir()) } else { ft.is_dir() };
        if !is_dir {
            continue;
        }
        if dirs.len() >= MAX_ENTRIES {
            out.truncated = true;
            break;
        }
        dirs.push(Entry { kind: if is_link { EntryKind::Link } else { EntryKind::Dir }, name, path: entry.path() });
    }
    dirs.sort_by_key(|e| e.name.to_lowercase());
    out.entries = dirs;
    out
}

#[cfg(windows)]
fn is_reparse(md: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    md.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn is_reparse(_md: &std::fs::Metadata) -> bool {
    false
}

/// Available drive roots (`C:\`, `D:\`, ...). Uses `GetLogicalDrives`, which performs no I/O, so an absent or slow
/// removable/network drive cannot hang the listing. Non-Windows: the filesystem root.
pub fn drives() -> Vec<Entry> {
    #[cfg(windows)]
    {
        unsafe extern "system" {
            fn GetLogicalDrives() -> u32;
        }
        // SAFETY: a plain Win32 query without arguments or side effects.
        let mask = unsafe { GetLogicalDrives() };
        (0..26u8)
            .filter(|i| mask & (1 << i) != 0)
            .map(|i| {
                let name = format!("{}:\\", (b'A' + i) as char);
                Entry { kind: EntryKind::Drive, path: PathBuf::from(&name), name }
            })
            .collect()
    }
    #[cfg(not(windows))]
    {
        vec![Entry { kind: EntryKind::Drive, name: "/".into(), path: PathBuf::from("/") }]
    }
}

/// Canonical form used only for loop detection (never shown or used to navigate).
fn canonical(p: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(p).ok()
}

/// Decides whether entering `target` from `chain` (canonical paths already visited in this navigation) would loop.
/// A link whose real location is the current directory or any ancestor visited so far is refused.
pub fn would_loop(chain: &[PathBuf], target: &Path) -> bool {
    match canonical(target) {
        Some(c) => chain.iter().any(|v| v == &c || v.starts_with(&c)),
        None => false,
    }
}

/// Navigation state: the current directory plus the canonical chain used for loop checks.
#[derive(Clone, Debug)]
pub struct Cursor {
    pub path: Option<PathBuf>,
    chain: Vec<PathBuf>,
}

impl Cursor {
    /// `None` path = the drive list.
    pub fn new(start: Option<PathBuf>) -> Cursor {
        let chain = start.as_deref().and_then(canonical).into_iter().collect();
        Cursor { path: start, chain }
    }

    /// Moves into `target`; fails (leaving the cursor untouched) when it is not a directory or would loop.
    pub fn enter(&mut self, target: &Path, is_link: bool) -> Result<(), String> {
        if !target.is_dir() {
            return Err(format!("{} is not an accessible directory", target.display()));
        }
        if is_link && would_loop(&self.chain, target) {
            return Err(format!("{} is a link back to a folder you are already inside; not entering", target.display()));
        }
        if let Some(c) = canonical(target) {
            self.chain.push(c);
        }
        self.path = Some(target.to_path_buf());
        Ok(())
    }

    /// Jumps to an absolute path typed or chosen from a list, restarting the loop chain.
    pub fn jump(&mut self, target: &Path) -> Result<(), String> {
        if !target.is_dir() {
            return Err(format!("{} is not an accessible directory", target.display()));
        }
        *self = Cursor::new(Some(target.to_path_buf()));
        Ok(())
    }

    /// The parent directory, or the drive list above a drive root.
    pub fn up(&mut self) {
        let Some(p) = self.path.clone() else { return };
        self.chain.pop();
        self.path = p.parent().filter(|x| !x.as_os_str().is_empty()).map(Path::to_path_buf);
        if self.path.is_none() {
            self.chain.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(root: &Path, names: &[&str]) {
        for n in names {
            std::fs::create_dir_all(root.join(n)).unwrap();
        }
    }

    #[test]
    fn lists_only_directories_sorted_filtered_and_hides_dot_dirs() {
        let d = tempfile::tempdir().unwrap();
        mk(d.path(), &["beta", "Alpha", ".hidden", "日本語 dir", "with space"]);
        std::fs::write(d.path().join("file.txt"), "x").unwrap();
        let names = |l: &Listing| l.entries.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&list_dir(d.path(), "", false)), ["Alpha", "beta", "with space", "日本語 dir"]);
        assert!(names(&list_dir(d.path(), "", true)).contains(&".hidden".to_string()));
        assert_eq!(names(&list_dir(d.path(), "ALP", false)), ["Alpha"], "filter is case-insensitive");
        assert!(list_dir(d.path(), "file", false).entries.is_empty(), "files are never listed");
    }

    #[test]
    fn unreadable_or_missing_directory_is_an_error_not_a_panic() {
        let d = tempfile::tempdir().unwrap();
        let l = list_dir(&d.path().join("nope"), "", false);
        assert!(l.error.is_some() && l.entries.is_empty());
    }

    #[test]
    fn large_listings_are_bounded() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..(MAX_ENTRIES + 50) {
            std::fs::create_dir(d.path().join(format!("d{i:05}"))).unwrap();
        }
        let l = list_dir(d.path(), "", false);
        assert_eq!(l.entries.len(), MAX_ENTRIES);
        assert!(l.truncated);
        assert_eq!(list_dir(d.path(), "d00007", false).entries.len(), 1, "a filter reaches entries beyond the cap");
    }

    #[test]
    fn cursor_walks_up_and_refuses_non_directories() {
        let d = tempfile::tempdir().unwrap();
        mk(d.path(), &["a/b"]);
        let mut c = Cursor::new(Some(d.path().to_path_buf()));
        c.enter(&d.path().join("a"), false).unwrap();
        c.enter(&d.path().join("a/b"), false).unwrap();
        c.up();
        assert_eq!(c.path.as_deref(), Some(d.path().join("a").as_path()));
        let before = c.path.clone();
        assert!(c.enter(&d.path().join("missing"), false).is_err());
        assert_eq!(c.path, before, "a failed move never selects a different directory");
        assert!(!drives().is_empty());
    }

    #[test]
    fn link_loops_are_refused() {
        let d = tempfile::tempdir().unwrap();
        mk(d.path(), &["a/b"]);
        let link = d.path().join("a/b/back");
        // A directory symlink needs privileges on Windows; a junction does not. Skip when neither can be created.
        let made = if cfg!(windows) {
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(d.path().join("a"))
                .output()
                .is_ok_and(|o| o.status.success())
        } else {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(d.path().join("a"), &link).is_ok()
            }
            #[cfg(not(unix))]
            {
                false
            }
        };
        if !made {
            eprintln!("note: could not create a directory link here; loop test skipped");
            return;
        }
        let listing = list_dir(&d.path().join("a/b"), "", false);
        let e = listing.entries.iter().find(|e| e.name == "back").expect("link is listed");
        assert_eq!(e.kind, EntryKind::Link, "links are marked, not followed");
        let mut c = Cursor::new(Some(d.path().to_path_buf()));
        c.enter(&d.path().join("a"), false).unwrap();
        c.enter(&d.path().join("a/b"), false).unwrap();
        let err = c.enter(&link, true).unwrap_err();
        assert!(err.contains("link back"), "{err}");
        assert_eq!(c.path.as_deref(), Some(d.path().join("a/b").as_path()));
    }
}
