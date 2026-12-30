//! Declarative custom CLI integrations (`<config dir>/integrations/*.toml`).
//!
//! A manifest describes how to detect, start and (optionally) resume a CLI and, optionally, how to read its JSONL
//! history. It is data only: arguments are structured arrays (never a shell string), the only placeholders are
//! `{session_id}` and `{cwd}`, and nothing a manifest says can delete files. An integration is usable only after
//! the user approved the exact manifest and the executable it resolves to (`agentterm integrations approve`);
//! editing the manifest or pointing it elsewhere requires approval again. Anything the manifest cannot express
//! stays unsupported: there is no guessing of unknown history formats.
use crate::domain::AgentId;
use crate::error::{Error, Result, io_err};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const SCHEMA: u32 = 1;
const MAX_MANIFEST_BYTES: u64 = 64 << 10;
const MAX_MANIFESTS: usize = 16;
const MAX_ARGS: usize = 32;
const MAX_ARG_LEN: usize = 256;
const MAX_ROOTS: usize = 8;
/// Ids of the built-in adapters. Recognized tools without an adapter (copilot, qwen, aider, ollama) may be provided by a manifest.
const RESERVED_IDS: &[&str] = &["codex", "claude", "gemini", "opencode", "unknown"];
/// Interpreters that would turn a manifest into an arbitrary-code launcher.
const SHELLS: &[&str] =
    &["cmd", "powershell", "pwsh", "bash", "sh", "zsh", "fish", "wscript", "cscript", "mshta", "wsl", "python", "node", "perl", "ruby"];

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DirPolicy {
    /// A working directory must be given (the default).
    #[default]
    Required,
    Optional,
    /// The tool ignores the working directory: it is never passed.
    None,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ArgsSpec {
    #[serde(default)]
    pub args: Vec<String>,
}

/// Declarative mapping for a JSONL history: one JSON object per line, fields addressed by JSON pointers.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HistorySpec {
    /// Only `jsonl` is supported; any other value makes the history unsupported.
    pub format: String,
    pub roots: Vec<PathBuf>,
    /// Session id (first line that has it); the file name is used when absent.
    pub id: Option<String>,
    pub cwd: Option<String>,
    pub title: Option<String>,
    /// RFC 3339 creation time.
    pub created: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    /// Pointers that locate a message on a line: its role (`user` / `assistant`) and its text.
    pub role: String,
    pub text: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: u32,
    pub id: String,
    pub display_name: String,
    /// Bare executable name (resolved on PATH) or an absolute file path.
    pub executable: String,
    #[serde(default = "default_version_args")]
    pub version_args: Vec<String>,
    #[serde(default)]
    pub working_directory: DirPolicy,
    #[serde(default)]
    pub new_session: ArgsSpec,
    pub resume: Option<ArgsSpec>,
    pub history: Option<HistorySpec>,
}

fn default_version_args() -> Vec<String> {
    vec!["--version".into()]
}

fn bad<T>(m: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(m.into()))
}

fn check_args(what: &str, args: &[String], allow_session: bool) -> Result<()> {
    if args.len() > MAX_ARGS {
        return bad(format!("{what}: at most {MAX_ARGS} arguments"));
    }
    for a in args {
        if a.len() > MAX_ARG_LEN || a.contains('\0') || a.contains('\n') || a.contains('\r') {
            return bad(format!("{what}: an argument is too long or contains a control character"));
        }
        let mut rest = a.as_str();
        while let Some(i) = rest.find('{') {
            let tail = &rest[i..];
            let Some(j) = tail.find('}') else { return bad(format!("{what}: unbalanced '{{' in {a:?}")) };
            match &tail[..=j] {
                "{cwd}" => {}
                "{session_id}" if allow_session => {}
                other => {
                    return bad(format!(
                        "{what}: placeholder {other} is not allowed here (use {{cwd}}{})",
                        if allow_session { " or {session_id}" } else { "" }
                    ));
                }
            }
            rest = &tail[j + 1..];
        }
        if rest.contains('}') {
            return bad(format!("{what}: unbalanced '}}' in {a:?}"));
        }
    }
    Ok(())
}

fn check_pointer(what: &str, p: &str) -> Result<()> {
    if p.is_empty() || p.len() > 128 || !p.starts_with('/') || p.contains('\0') {
        return bad(format!("history.{what}: must be a JSON pointer such as /payload/cwd"));
    }
    Ok(())
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Manifest> {
        let m: Manifest = toml::from_str(text).map_err(|e| Error::Invalid(format!("manifest: {}", e.message())))?;
        m.validate()?;
        Ok(m)
    }

    pub fn agent_id(&self) -> Result<AgentId> {
        AgentId::new(&self.id).map_err(|e| Error::Invalid(format!("manifest id: {e}")))
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema != SCHEMA {
            return bad(format!("unsupported manifest schema {} (this AgentTerm reads schema {SCHEMA})", self.schema));
        }
        self.agent_id()?;
        if RESERVED_IDS.contains(&self.id.as_str()) {
            return bad(format!("id '{}' belongs to a built-in integration", self.id));
        }
        let name = self.display_name.trim();
        if name.is_empty() || name.chars().count() > 40 || name.chars().any(char::is_control) {
            return bad("display_name must be 1-40 printable characters");
        }
        self.validate_executable()?;
        check_args("version_args", &self.version_args, false)?;
        check_args("new_session.args", &self.new_session.args, false)?;
        if let Some(r) = &self.resume {
            check_args("resume.args", &r.args, true)?;
            if !r.args.iter().any(|a| a.contains("{session_id}")) {
                return bad("resume.args must contain {session_id}; otherwise it would not resume a specific session");
            }
        }
        if let Some(h) = &self.history {
            if h.format != "jsonl" {
                return bad(format!(
                    "history.format '{}' is not supported (only 'jsonl'); remove [history] for a launch-only integration",
                    h.format
                ));
            }
            if h.roots.is_empty() || h.roots.len() > MAX_ROOTS {
                return bad(format!("history.roots needs 1 to {MAX_ROOTS} absolute directories"));
            }
            if let Some(r) =
                h.roots.iter().find(|r| !r.is_absolute() || r.components().any(|c| matches!(c, std::path::Component::ParentDir)))
            {
                return bad(format!("history root {} must be an absolute path without '..'", r.display()));
            }
            check_pointer("role", &h.role)?;
            check_pointer("text", &h.text)?;
            for (k, v) in [
                ("id", &h.id),
                ("cwd", &h.cwd),
                ("title", &h.title),
                ("created", &h.created),
                ("provider", &h.provider),
                ("model", &h.model),
            ] {
                if let Some(v) = v {
                    check_pointer(k, v)?;
                }
            }
        }
        Ok(())
    }

    fn validate_executable(&self) -> Result<()> {
        let exe = self.executable.trim();
        if exe.is_empty() || exe.len() > 260 || exe.contains('\0') || exe.chars().any(char::is_whitespace) && !Path::new(exe).is_absolute()
        {
            return bad("executable must be a bare file name or an absolute path");
        }
        let path = Path::new(exe);
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_ascii_lowercase();
        if SHELLS.contains(&stem.as_str()) {
            return bad(format!("executable '{stem}' is a shell or interpreter; a manifest must name the tool itself"));
        }
        if path.is_absolute() {
            if path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
                return bad("executable path must not contain '..'");
            }
        } else if exe.contains(['/', '\\', ':']) || !exe.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) {
            return bad("executable must be a bare file name ([A-Za-z0-9._-]) or an absolute path");
        }
        Ok(())
    }

    /// Resolves the executable: an absolute path must exist, a bare name is looked up on PATH.
    pub fn resolve_executable(&self) -> Option<PathBuf> {
        crate::platform::find_executable(self.executable.trim())
    }

    /// Argument vector with placeholders substituted. Each manifest argument stays exactly one argument.
    pub fn expand(args: &[String], session_id: Option<&str>, cwd: Option<&Path>) -> Vec<std::ffi::OsString> {
        args.iter()
            .map(|a| {
                let mut s = a.clone();
                if let Some(id) = session_id {
                    s = s.replace("{session_id}", id);
                }
                if let Some(d) = cwd {
                    // `{cwd}` is the whole argument or part of one; it never splits into several.
                    let mut os = std::ffi::OsString::new();
                    let mut parts = s.split("{cwd}").peekable();
                    while let Some(p) = parts.next() {
                        os.push(p);
                        if parts.peek().is_some() {
                            os.push(d.as_os_str());
                        }
                    }
                    return os;
                }
                std::ffi::OsString::from(s)
            })
            .collect()
    }
}

/// Approval fingerprint of the manifest bytes: `sha256:<hex>`. Only this exact file content stays approved.
pub fn fingerprint(bytes: &[u8]) -> String {
    format!("sha256:{}", crate::sha256::hex(bytes))
}

/// Executables larger than this are identified by path, size and modification time only (never fully read).
const MAX_HASHED_EXE: u64 = 256 * 1024 * 1024;

/// What identifies the approved executable: where it is, how big and when it was written, and (when small enough to
/// read once) the SHA-256 of its bytes. Only the single resolved file is read, never a directory.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct ExeIdentity {
    pub size: u64,
    /// Modification time, nanoseconds since the Unix epoch.
    pub mtime_ns: u128,
    pub sha256: Option<String>,
}

impl ExeIdentity {
    fn cheap(path: &Path) -> Option<ExeIdentity> {
        let m = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
        let mtime_ns = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
        Some(ExeIdentity { size: m.len(), mtime_ns, sha256: None })
    }

    /// Full identity: adds the content hash when the file is within the size bound.
    pub fn read(path: &Path) -> Option<ExeIdentity> {
        let mut id = Self::cheap(path)?;
        if id.size <= MAX_HASHED_EXE {
            let f = std::fs::File::open(path).ok()?;
            id.sha256 = crate::sha256::hex_of_reader(f, MAX_HASHED_EXE).ok().flatten();
            id.sha256.as_ref()?;
        }
        Some(id)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Approval {
    pub fingerprint: String,
    /// Resolved executable that was approved.
    pub executable: String,
    /// Identity of that file at approval time. Absent in approvals written before 0.6.1, which are therefore stale.
    #[serde(default)]
    pub identity: Option<ExeIdentity>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct Approvals {
    #[serde(default)]
    pub approved: BTreeMap<String, Approval>,
}

impl Approvals {
    fn path(dir: &Path) -> PathBuf {
        dir.join("approvals.json")
    }

    pub fn load(dir: &Path) -> Approvals {
        std::fs::read(Self::path(dir)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir).map_err(io_err(format!("creating {}", dir.display())))?;
        let tmp = dir.join("approvals.json.tmp");
        let text = serde_json::to_string_pretty(self).map_err(|e| Error::Invalid(e.to_string()))?;
        std::fs::write(&tmp, text).map_err(io_err(format!("writing {}", tmp.display())))?;
        std::fs::rename(&tmp, Self::path(dir)).map_err(io_err("saving approvals"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Approved,
    /// Never approved, edited since, or resolves to a different executable.
    NeedsApproval(String),
    Invalid(String),
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub file: PathBuf,
    /// `None` when the file did not even parse.
    pub manifest: Option<Manifest>,
    pub fingerprint: String,
    pub status: Status,
}

/// Reads every manifest of `dir` (bounded) and classifies it. Never executes anything.
pub fn load_dir(dir: &Path) -> Vec<Entry> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("toml")))
        .collect();
    files.sort();
    files.truncate(MAX_MANIFESTS);
    let approvals = Approvals::load(dir);
    let mut seen = std::collections::HashSet::new();
    files
        .into_iter()
        .map(|file| {
            let invalid = |m: String, fp: String| Entry { file: file.clone(), manifest: None, fingerprint: fp, status: Status::Invalid(m) };
            let meta = std::fs::metadata(&file);
            if meta.map(|m| m.len() > MAX_MANIFEST_BYTES).unwrap_or(true) {
                return invalid(format!("unreadable or larger than {MAX_MANIFEST_BYTES} bytes"), String::new());
            }
            let Ok(bytes) = std::fs::read(&file) else { return invalid("unreadable".into(), String::new()) };
            let fp = fingerprint(&bytes);
            let manifest = match std::str::from_utf8(&bytes).map_err(|_| Error::Invalid("not UTF-8".into())).and_then(Manifest::parse) {
                Ok(m) => m,
                Err(e) => return invalid(e.to_string(), fp),
            };
            if !seen.insert(manifest.id.clone()) {
                return Entry { file, status: Status::Invalid(format!("duplicate id '{}'", manifest.id)), manifest: None, fingerprint: fp };
            }
            let exe = manifest.resolve_executable().map(|p| p.to_string_lossy().into_owned());
            let status = match approvals.approved.get(&manifest.id) {
                None => Status::NeedsApproval("not approved yet".into()),
                Some(a) => judge(a, &fp, exe.as_deref()),
            };
            Entry { file, manifest: Some(manifest), fingerprint: fp, status }
        })
        .collect()
}

impl Approval {
    /// Full check used right before launching: same path and the same bytes (hash) as when approved.
    pub fn still_matches(&self, exe: &Path) -> bool {
        let (Some(then), Some(now)) = (self.identity.as_ref(), ExeIdentity::read(exe)) else { return false };
        exe.to_string_lossy() == self.executable.as_str()
            && then.size == now.size
            && match (&then.sha256, &now.sha256) {
                (Some(a), Some(b)) => a == b,
                // Too large to hash: path, size and time are the identity.
                (None, None) => then.mtime_ns == now.mtime_ns,
                _ => false,
            }
    }
}

/// Compares an approval with what exists now. Any difference withdraws the integration until the user approves again.
fn judge(a: &Approval, fp: &str, exe: Option<&str>) -> Status {
    let stale = |m: &str| Status::NeedsApproval(m.into());
    if !a.fingerprint.starts_with("sha256:") || a.identity.is_none() {
        return stale("the approval predates content hashes; approve it again");
    }
    if a.fingerprint != fp {
        return stale("the manifest changed since it was approved");
    }
    let Some(exe) = exe else { return stale("the approved executable is not available (not installed or moved)") };
    if exe != a.executable {
        return stale("the executable resolves to a different file than the approved one");
    }
    let (Some(then), Some(now)) = (a.identity.as_ref(), ExeIdentity::cheap(Path::new(exe))) else {
        return stale("the approved executable could not be inspected");
    };
    if then.size != now.size {
        return stale("the executable was replaced or updated since it was approved");
    }
    if then.mtime_ns == now.mtime_ns {
        return Status::Approved;
    }
    // Written again with the same size: only identical content stays approved.
    match (&then.sha256, ExeIdentity::read(Path::new(exe)).and_then(|i| i.sha256)) {
        (Some(h), Some(n)) if *h == n => Status::Approved,
        _ => stale("the executable was replaced or updated since it was approved"),
    }
}

/// Records the user's approval of `id` as it is now. Fails when the executable cannot be resolved.
pub fn approve(dir: &Path, id: &str) -> Result<Approval> {
    let entry = load_dir(dir)
        .into_iter()
        .find(|e| e.manifest.as_ref().is_some_and(|m| m.id == id))
        .ok_or_else(|| Error::Invalid(format!("no valid manifest with id '{id}' in {}", dir.display())))?;
    let m = entry.manifest.expect("filtered above");
    let exe =
        m.resolve_executable().ok_or_else(|| Error::Invalid(format!("executable '{}' was not found; install it first", m.executable)))?;
    let identity =
        ExeIdentity::read(&exe).ok_or_else(|| Error::Invalid(format!("cannot read '{}' to record its identity", exe.display())))?;
    let approval = Approval { fingerprint: entry.fingerprint, executable: exe.to_string_lossy().into_owned(), identity: Some(identity) };
    let mut all = Approvals::load(dir);
    all.approved.insert(id.to_string(), approval.clone());
    all.save(dir)?;
    Ok(approval)
}

/// Removes the approval of `id` (the manifest file is left alone). Returns whether one existed.
pub fn revoke(dir: &Path, id: &str) -> Result<bool> {
    let mut all = Approvals::load(dir);
    let had = all.approved.remove(id).is_some();
    if had {
        all.save(dir)?;
    }
    Ok(had)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(extra: &str) -> String {
        format!("schema = 1\nid = \"mytool\"\ndisplay_name = \"My Tool\"\nexecutable = \"mytool\"\n{extra}")
    }

    #[test]
    fn minimal_manifest_is_launch_only() {
        let m = Manifest::parse(&ok("")).unwrap();
        assert!(m.resume.is_none() && m.history.is_none());
        assert_eq!(m.working_directory, DirPolicy::Required);
        assert_eq!(m.version_args, ["--version"]);
    }

    #[test]
    fn rejects_bad_identity_schema_and_unknown_fields() {
        assert!(Manifest::parse(&ok("").replace("schema = 1", "schema = 2")).is_err());
        assert!(Manifest::parse(&ok("").replace("\"mytool\"\ndisplay", "\"My Tool\"\ndisplay")).is_err(), "uppercase/space id");
        assert!(Manifest::parse(&ok("").replace("id = \"mytool\"", "id = \"codex\"")).is_err(), "built-in id is reserved");
        assert!(Manifest::parse(&ok("run = \"rm -rf /\"\n")).is_err(), "unknown fields are rejected");
        assert!(Manifest::parse(&ok("delete = true\n")).is_err(), "there is no way to ask for deletion");
    }

    #[test]
    fn executables_must_be_the_tool_not_a_shell_or_a_path_trick() {
        for bad in ["cmd", "powershell.exe", "bash", "C:\\\\Windows\\\\System32\\\\cmd.exe", "..\\\\x", "a b", "sub/dir", "x;y"] {
            let t = ok("").replace("executable = \"mytool\"", &format!("executable = \"{bad}\""));
            assert!(Manifest::parse(&t).is_err(), "{bad}");
        }
        let abs = ok("").replace("executable = \"mytool\"", "executable = \"C:\\\\Tools\\\\my tool\\\\mytool.exe\"");
        assert!(Manifest::parse(&abs).is_ok(), "absolute paths may contain spaces");
    }

    #[test]
    fn placeholders_are_a_closed_set_and_resume_needs_a_session() {
        assert!(Manifest::parse(&ok("[resume]\nargs = [\"--resume\", \"{session_id}\"]\n")).is_ok());
        assert!(Manifest::parse(&ok("[resume]\nargs = [\"--continue\"]\n")).is_err(), "resume must name a session");
        assert!(Manifest::parse(&ok("[new_session]\nargs = [\"{session_id}\"]\n")).is_err(), "no session id for a new session");
        assert!(Manifest::parse(&ok("[new_session]\nargs = [\"{env}\"]\n")).is_err());
        assert!(Manifest::parse(&ok("[new_session]\nargs = [\"--dir={cwd}\"]\n")).is_ok());
        assert!(Manifest::parse(&ok("[new_session]\nargs = [\"a\\nb\"]\n")).is_err());
    }

    #[test]
    fn unknown_history_formats_and_relative_roots_are_refused() {
        let h = |fmt: &str, root: &str| {
            ok(&format!("[history]\nformat = \"{fmt}\"\nroots = [\"{root}\"]\nrole = \"/role\"\ntext = \"/text\"\n"))
        };
        assert!(Manifest::parse(&h("jsonl", "C:\\\\Users\\\\x\\\\.mytool")).is_ok());
        assert!(Manifest::parse(&h("sqlite", "C:\\\\Users\\\\x")).is_err());
        assert!(Manifest::parse(&h("jsonl", "relative/dir")).is_err());
        assert!(Manifest::parse(&h("jsonl", "C:\\\\a\\\\..\\\\b")).is_err());
    }

    #[test]
    fn expansion_keeps_each_argument_as_one_argument() {
        let args = vec!["--dir={cwd}".to_string(), "--id".to_string(), "{session_id}".to_string()];
        let out = Manifest::expand(&args, Some("abc; rm -rf"), Some(Path::new("C:/a b;c")));
        assert_eq!(out.len(), 3);
        assert_eq!(out[0], std::ffi::OsString::from("--dir=C:/a b;c"));
        assert_eq!(out[2], std::ffi::OsString::from("abc; rm -rf"));
    }

    #[test]
    fn approval_is_bound_to_the_manifest_bytes_and_the_executable() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("mytool.exe");
        std::fs::write(&exe, "").unwrap();
        let dir = d.path().join("integrations");
        std::fs::create_dir_all(&dir).unwrap();
        let text = ok("").replace("executable = \"mytool\"", &format!("executable = {:?}", exe.to_string_lossy()));
        std::fs::write(dir.join("mytool.toml"), &text).unwrap();
        let status = || load_dir(&dir).remove(0).status;
        assert!(matches!(status(), Status::NeedsApproval(_)), "unknown executables are never trusted by default");
        approve(&dir, "mytool").unwrap();
        assert_eq!(status(), Status::Approved);
        std::fs::write(dir.join("mytool.toml"), format!("{text}[new_session]\nargs = [\"--x\"]\n")).unwrap();
        assert!(matches!(status(), Status::NeedsApproval(m) if m.contains("changed")));
        approve(&dir, "mytool").unwrap();
        assert!(revoke(&dir, "mytool").unwrap());
        assert!(matches!(status(), Status::NeedsApproval(_)));
    }

    #[test]
    fn invalid_and_duplicate_manifests_do_not_block_the_others() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.toml"), ok("")).unwrap();
        std::fs::write(d.path().join("b.toml"), ok("")).unwrap();
        std::fs::write(d.path().join("c.toml"), "garbage = [").unwrap();
        std::fs::write(d.path().join("d.txt"), "ignored").unwrap();
        let e = load_dir(d.path());
        assert_eq!(e.len(), 3);
        assert_eq!(e.iter().filter(|e| matches!(e.status, Status::Invalid(_))).count(), 2);
    }
}
