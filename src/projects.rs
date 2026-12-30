//! Project metadata: favorites and aliases, kept in `projects.json` in AgentTerm's data directory.
//!
//! Projects themselves are derived from the session index (working directories); nothing is ever written into a
//! project directory. Directories are compared through [`path_key`], which follows the platform's path semantics.
use crate::error::{Result, io_err};
use crate::storage::ProjectRow;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MAX_ENTRIES: usize = 2000;
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_ALIAS: usize = 60;

/// Identity of a directory for comparison. Windows paths are case-insensitive and accept both separators; elsewhere
/// paths are case-sensitive. Trailing separators never matter.
pub fn path_key(p: &Path) -> String {
    let s = p.to_string_lossy();
    let trimmed = s.trim_end_matches(['\\', '/']);
    let trimmed = if trimmed.is_empty() && !s.is_empty() { &s[..1] } else { trimmed };
    if cfg!(windows) {
        let k = trimmed.replace('/', "\\").to_lowercase();
        // `C:` and `C:\` are the same drive root.
        if k.len() == 2 && k.ends_with(':') { format!("{k}\\") } else { k }
    } else {
        trimmed.to_string()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectMeta {
    /// Directory as the user last saw it (display only; identity is `path_key`).
    pub directory: String,
    #[serde(default)]
    pub alias: Option<String>,
    #[serde(default)]
    pub favorite: bool,
    /// Saved workspace ids associated with this project.
    #[serde(default)]
    pub workspaces: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct FileFormat {
    #[serde(default)]
    projects: BTreeMap<String, ProjectMeta>,
}

pub struct ProjectStore {
    path: PathBuf,
    entries: BTreeMap<String, ProjectMeta>,
    /// Set when an unreadable file was moved aside while loading.
    pub warning: Option<String>,
}

/// A project as shown in lists: index facts plus user metadata.
#[derive(Clone, Debug)]
pub struct Project {
    pub directory: PathBuf,
    pub name: String,
    pub sessions: usize,
    pub latest: i64,
    pub alias: Option<String>,
    pub favorite: bool,
    pub exists: bool,
}

/// Saved workspaces with a slot in `dir` (Windows path identity). Derived on demand, so nothing extra is stored.
pub fn workspaces_in<'a>(dir: &Path, items: &'a [crate::workspaces::Workspace]) -> Vec<&'a crate::workspaces::Workspace> {
    let key = path_key(dir);
    items.iter().filter(|w| w.entries.iter().any(|s| path_key(Path::new(&s.dir)) == key)).collect()
}

impl Project {
    pub fn display_name(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

impl ProjectStore {
    pub fn path_for(paths: &crate::platform::AppPaths) -> PathBuf {
        paths.data_dir.join("projects.json")
    }

    /// Never fails: an unreadable, oversized or malformed file is renamed aside and reported in `warning`.
    pub fn load(path: &Path) -> ProjectStore {
        let mut store = ProjectStore { path: path.to_path_buf(), entries: BTreeMap::new(), warning: None };
        let Ok(meta) = std::fs::metadata(path) else { return store };
        let parsed = if meta.len() > MAX_FILE_BYTES {
            Err("file is too large".to_string())
        } else {
            std::fs::read_to_string(path)
                .map_err(|e| e.to_string())
                .and_then(|t| serde_json::from_str::<FileFormat>(&t).map_err(|e| e.to_string()))
        };
        match parsed {
            Ok(f) => {
                store.entries = f
                    .projects
                    .into_iter()
                    .take(MAX_ENTRIES)
                    .map(|(k, mut v)| {
                        v.directory = crate::sanitize::one_line(&v.directory, 1024);
                        v.alias = v.alias.map(|a| crate::sanitize::one_line(&a, MAX_ALIAS)).filter(|a| !a.is_empty());
                        (k, v)
                    })
                    .collect();
            }
            Err(why) => {
                let aside = path.with_extension(format!("corrupt-{}", std::process::id()));
                let moved = std::fs::rename(path, &aside).is_ok();
                store.warning = Some(format!(
                    "projects.json was unreadable ({why}); {}",
                    if moved { "it was set aside" } else { "it was left in place" }
                ));
            }
        }
        store
    }

    fn save(&self) -> Result<()> {
        let body = serde_json::to_string_pretty(&FileFormat { projects: self.entries.clone() }).unwrap_or_default();
        if let Some(d) = self.path.parent() {
            std::fs::create_dir_all(d).map_err(io_err(format!("creating {}", d.display())))?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, body).map_err(io_err(format!("writing {}", tmp.display())))?;
        std::fs::rename(&tmp, &self.path).map_err(io_err(format!("replacing {}", self.path.display())))
    }

    pub fn get(&self, dir: &Path) -> Option<&ProjectMeta> {
        self.entries.get(&path_key(dir))
    }

    fn entry(&mut self, dir: &Path) -> &mut ProjectMeta {
        let key = path_key(dir);
        self.entries.entry(key).or_insert_with(|| ProjectMeta { directory: dir.to_string_lossy().into_owned(), ..Default::default() })
    }

    /// Prunes entries that carry no information, so the file never grows with untouched projects.
    fn prune(&mut self) {
        self.entries.retain(|_, m| m.favorite || m.alias.is_some() || !m.workspaces.is_empty());
    }

    pub fn set_favorite(&mut self, dir: &Path, favorite: bool) -> Result<()> {
        if self.get(dir).is_none() && self.entries.len() >= MAX_ENTRIES {
            return Err(crate::error::Error::Invalid("too many saved projects".into()));
        }
        self.entry(dir).favorite = favorite;
        self.prune();
        self.save()
    }

    /// An empty alias clears it. Aliases are single-line, bounded text.
    pub fn set_alias(&mut self, dir: &Path, alias: &str) -> Result<()> {
        let a = crate::sanitize::one_line(alias, MAX_ALIAS);
        self.entry(dir).alias = (!a.trim().is_empty()).then_some(a);
        self.prune();
        self.save()
    }

    pub fn associate_workspace(&mut self, dir: &Path, workspace_id: &str) -> Result<()> {
        let e = self.entry(dir);
        if !e.workspaces.iter().any(|w| w == workspace_id) {
            e.workspaces.push(workspace_id.to_string());
        }
        self.save()
    }

    /// Workspace ids associated with a project directory.
    pub fn workspaces_of(&self, dir: &Path) -> Vec<String> {
        self.get(dir).map(|m| m.workspaces.clone()).unwrap_or_default()
    }

    /// Index projects merged by directory identity (so `C:\Proj` and `c:/proj` are one project on Windows), with
    /// metadata applied. Favorites first, then most recent activity.
    pub fn merge(&self, rows: Vec<ProjectRow>) -> Vec<Project> {
        let mut by_key: BTreeMap<String, Project> = BTreeMap::new();
        for r in rows {
            let key = path_key(&r.directory);
            let meta = self.entries.get(&key);
            let p = by_key.entry(key).or_insert_with(|| Project {
                exists: r.directory.is_dir(),
                directory: r.directory.clone(),
                name: r.name.clone(),
                sessions: 0,
                latest: 0,
                alias: meta.and_then(|m| m.alias.clone()),
                favorite: meta.is_some_and(|m| m.favorite),
            });
            p.sessions += r.sessions;
            if r.latest > p.latest {
                p.latest = r.latest;
                p.directory = r.directory;
                p.name = r.name;
            }
        }
        // Favorites and aliased projects without sessions still appear, so a favorite never vanishes from the list.
        for (key, m) in &self.entries {
            if !by_key.contains_key(key) && m.favorite {
                let dir = PathBuf::from(&m.directory);
                let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| m.directory.clone());
                by_key.insert(
                    key.clone(),
                    Project { exists: dir.is_dir(), directory: dir, name, sessions: 0, latest: 0, alias: m.alias.clone(), favorite: true },
                );
            }
        }
        let mut v: Vec<Project> = by_key.into_values().collect();
        v.sort_by(|a, b| b.favorite.cmp(&a.favorite).then(b.latest.cmp(&a.latest)).then(a.name.cmp(&b.name)));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(d: &str, n: usize, latest: i64) -> ProjectRow {
        ProjectRow {
            directory: PathBuf::from(d),
            name: Path::new(d).file_name().unwrap().to_string_lossy().into_owned(),
            sessions: n,
            latest,
        }
    }

    #[test]
    fn path_keys_follow_platform_semantics() {
        assert_eq!(path_key(Path::new("/a/b/")), path_key(Path::new("/a/b")));
        if cfg!(windows) {
            assert_eq!(path_key(Path::new("C:/Proj/")), path_key(Path::new(r"c:\proj")));
            assert_eq!(path_key(Path::new("C:")), path_key(Path::new(r"C:\")));
        } else {
            assert_ne!(path_key(Path::new("/Proj")), path_key(Path::new("/proj")));
        }
    }

    #[test]
    fn metadata_persists_prunes_and_merges_duplicate_paths() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("projects.json");
        let mut s = ProjectStore::load(&file);
        let a = Path::new(if cfg!(windows) { r"C:\Work\App" } else { "/work/app" });
        s.set_favorite(a, true).unwrap();
        s.set_alias(a, "  My\u{1b}[31m app  ").unwrap();
        let s2 = ProjectStore::load(&file);
        assert!(s2.get(a).unwrap().alias.is_some());
        assert!(!s2.get(a).unwrap().alias.as_deref().unwrap().contains('\u{1b}'));
        let alt = if cfg!(windows) { "c:/work/app/" } else { "/work/app/" };
        let merged = s2.merge(vec![
            row(alt, 2, 10),
            row(&a.to_string_lossy(), 3, 20),
            row(if cfg!(windows) { r"C:\Other" } else { "/other" }, 1, 99),
        ]);
        assert_eq!(merged.len(), 2, "duplicate spellings of one path are one project");
        assert!(merged[0].favorite && merged[0].sessions == 5 && merged[0].alias.is_some(), "favorites sort first: {merged:?}");
        let mut s3 = ProjectStore::load(&file);
        s3.set_favorite(a, false).unwrap();
        s3.set_alias(a, "").unwrap();
        assert!(ProjectStore::load(&file).get(a).is_none(), "entries without information are pruned");
    }

    #[test]
    fn corrupt_file_is_set_aside_and_missing_directories_are_reported() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("projects.json");
        std::fs::write(&file, "{ not json").unwrap();
        let s = ProjectStore::load(&file);
        assert!(s.warning.is_some() && !file.exists());
        let merged = s.merge(vec![row(if cfg!(windows) { r"Z:\definitely\missing" } else { "/definitely/missing" }, 1, 1)]);
        assert!(!merged[0].exists);
    }
}
