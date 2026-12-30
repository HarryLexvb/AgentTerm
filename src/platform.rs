//! Operating-system integration: paths, executable lookup.
use std::env;
use std::path::{Path, PathBuf};

pub fn home_dir() -> Option<PathBuf> {
    env::var_os("USERPROFILE").or_else(|| env::var_os("HOME")).map(PathBuf::from).filter(|p| !p.as_os_str().is_empty())
}

/// Per-user locations for AgentTerm's own files.
#[derive(Clone, Debug)]
pub struct AppPaths {
    pub config_file: PathBuf,
    pub data_dir: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> AppPaths {
        if let Some(h) = env::var_os("AGENTTERM_HOME") {
            let h = PathBuf::from(h);
            return AppPaths { config_file: h.join("config.toml"), data_dir: h.join("data") };
        }
        let cfg = env::var_os("APPDATA")
            .map(PathBuf::from)
            .or_else(|| env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
            .or_else(|| home_dir().map(|h| h.join(".config")))
            .unwrap_or_else(|| PathBuf::from("."));
        let data = env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .or_else(|| env::var_os("XDG_DATA_HOME").map(PathBuf::from))
            .or_else(|| home_dir().map(|h| h.join(".local").join("share")))
            .unwrap_or_else(|| PathBuf::from("."));
        AppPaths { config_file: cfg.join("agentterm").join("config.toml"), data_dir: data.join("agentterm") }
    }
    pub fn index_db(&self) -> PathBuf {
        self.data_dir.join("index.db")
    }
    pub fn user_db(&self) -> PathBuf {
        self.data_dir.join("user.db")
    }
}

/// Resolves an executable on PATH (honouring PATHEXT on Windows) without running it.
pub fn find_executable(name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    if p.components().count() > 1 {
        return p.is_file().then(|| p.to_path_buf());
    }
    let exts: Vec<String> = if cfg!(windows) {
        let pathext = env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT".into());
        let mut v: Vec<String> = pathext.split(';').filter(|s| !s.is_empty()).map(|s| s.to_ascii_lowercase()).collect();
        v.insert(0, String::new());
        v
    } else {
        vec![String::new()]
    };
    for dir in env::split_paths(&env::var_os("PATH")?) {
        for ext in &exts {
            let cand = dir.join(format!("{name}{ext}"));
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

/// Short stable FNV-1a hash used for composite identities.
pub fn short_hash(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.to_lowercase().bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{:08x}", (h ^ (h >> 32)) as u32)
}
