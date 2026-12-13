//! Domain models. No dependency on the TUI, SQLite or the terminal host.
use std::ffi::OsString;
use std::path::PathBuf;

/// Presentation color role of an agent; the theme maps it to concrete colors (text labels always accompany it).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AgentColor {
    Cyan,
    Orange,
    Neutral,
}

/// Why an identifier was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidAgentId(pub String);

impl std::fmt::Display for InvalidAgentId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid agent id '{}': use 1-32 characters from a-z, 0-9, '-' and '_', starting with a letter", self.0)
    }
}

/// Stable identity of an agent integration. Serialized form is the plain id string (`codex`, `claude`, ...), which is
/// exactly what existing databases, registries, workspaces and configs already store.
///
/// Ids are validated (`[a-z][a-z0-9_-]{0,31}`) and interned, so the type is `Copy` and cheap to compare, hash and
/// order. Equality and hashing are by id string; ordering puts built-ins first (Codex, Claude), then others by id.
/// An id can be well formed without being registered (for example sessions of an uninstalled or removed agent):
/// the [`crate::agents::AgentRegistry`] decides availability, never the id itself.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct AgentId(&'static str);

/// Presentation metadata of a registered agent (leaked once per registration, so lookups are `&'static`).
#[derive(Clone, Copy, Debug)]
pub struct AgentDescriptor {
    pub id: AgentId,
    pub display: &'static str,
    pub color: AgentColor,
}

const MAX_INTERNED: usize = 64;

type Interned = std::sync::Mutex<Vec<(&'static str, Option<AgentDescriptor>)>>;

fn interner() -> &'static Interned {
    static I: std::sync::OnceLock<Interned> = std::sync::OnceLock::new();
    I.get_or_init(|| {
        std::sync::Mutex::new(vec![
            ("codex", Some(AgentDescriptor { id: AgentId("codex"), display: "Codex", color: AgentColor::Cyan })),
            ("claude", Some(AgentDescriptor { id: AgentId("claude"), display: "Claude", color: AgentColor::Orange })),
        ])
    })
}

impl AgentId {
    pub const CODEX: AgentId = AgentId("codex");
    pub const CLAUDE: AgentId = AgentId("claude");
    /// The built-in integrations that have adapters, in display order. Workspaces and staging accept any registered agent.
    pub const BUILTIN: [AgentId; 2] = [AgentId::CODEX, AgentId::CLAUDE];

    /// Validates and interns `s`. Accepts only lowercase ids; use [`AgentId::parse`] for user input.
    pub fn new(s: &str) -> std::result::Result<AgentId, InvalidAgentId> {
        let ok = !s.is_empty()
            && s.len() <= 32
            && s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
        if !ok {
            return Err(InvalidAgentId(s.chars().take(40).collect()));
        }
        let mut table = interner().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((known, _)) = table.iter().find(|(k, _)| *k == s) {
            return Ok(AgentId(known));
        }
        if table.len() >= MAX_INTERNED {
            return Err(InvalidAgentId(format!("{s} (too many distinct agents)")));
        }
        let leaked: &'static str = Box::leak(s.to_string().into_boxed_str());
        table.push((leaked, None));
        Ok(AgentId(leaked))
    }

    /// Case-insensitive parse of user or stored text. `None` when the text is not a valid id.
    pub fn parse(s: &str) -> Option<AgentId> {
        AgentId::new(&s.to_ascii_lowercase()).ok()
    }

    /// Placeholder for a stored id that is not even well formed (corrupt data): explicit, never another agent.
    pub fn unknown() -> AgentId {
        AgentId::new("unknown").expect("valid id")
    }

    pub fn as_str(self) -> &'static str {
        self.0
    }

    /// Two-letter row tag (`CX`, `CC`; other agents use the first two letters of their id), padded to three columns.
    pub fn tag(self) -> String {
        match self.0 {
            "codex" => "CX ".into(),
            "claude" => "CC ".into(),
            other => format!("{} ", other.chars().take(2).collect::<String>().to_uppercase()),
        }
    }

    pub fn is_builtin(self) -> bool {
        self == AgentId::CODEX || self == AgentId::CLAUDE
    }

    /// Registers presentation metadata (called by the registry). Built-in metadata cannot be replaced.
    pub fn set_descriptor(self, display: &str, color: AgentColor) {
        if self.is_builtin() {
            return;
        }
        let d = AgentDescriptor { id: self, display: Box::leak(display.to_string().into_boxed_str()), color };
        let mut table = interner().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = table.iter_mut().find(|(k, _)| *k == self.0) {
            e.1 = Some(d);
        }
    }

    pub fn descriptor(self) -> Option<AgentDescriptor> {
        let table = interner().lock().unwrap_or_else(|e| e.into_inner());
        table.iter().find(|(k, _)| *k == self.0).and_then(|(_, d)| *d)
    }

    /// Display name; an id without registered metadata shows as its id string (never silently as another agent).
    pub fn label(self) -> &'static str {
        self.descriptor().map(|d| d.display).unwrap_or(self.0)
    }

    pub fn color(self) -> AgentColor {
        self.descriptor().map(|d| d.color).unwrap_or(AgentColor::Neutral)
    }

    fn rank(self) -> (u8, &'static str) {
        match self.0 {
            "codex" => (0, ""),
            "claude" => (1, ""),
            other => (2, other),
        }
    }
}

impl serde::Serialize for AgentId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(self.0)
    }
}

impl<'de> serde::Deserialize<'de> for AgentId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<AgentId, D::Error> {
        let s = String::deserialize(d)?;
        AgentId::new(&s).map_err(serde::de::Error::custom)
    }
}

impl PartialOrd for AgentId {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for AgentId {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.rank().cmp(&other.rank())
    }
}

impl std::fmt::Display for AgentId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

/// A configuration profile (credentials/config root) for an agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    /// Stable identifier, e.g. `codex_default` or `claude_swap_work`.
    pub id: String,
    pub agent: AgentId,
    pub label: String,
    /// Config/storage root override (CODEX_HOME / CLAUDE_CONFIG_DIR) when not the default.
    pub config_dir: Option<PathBuf>,
    /// Opaque organization identifier used to attribute sessions (never a secret).
    pub owner_key: Option<String>,
    /// True when this profile is the currently active login for the agent.
    pub active: bool,
}

/// Normalized conversation. Unknown values stay `None`; nothing is fabricated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub internal_id: String,
    pub agent: AgentId,
    pub native_id: String,
    pub profile_id: Option<String>,
    pub title: Option<String>,
    pub project_name: Option<String>,
    pub working_directory: Option<PathBuf>,
    pub source_path: PathBuf,
    pub created_at: Option<i64>,
    pub updated_at: i64,
    pub message_count: u32,
    pub archived: bool,
    pub favorite: bool,
    pub alias: Option<String>,
    pub tags: Vec<String>,
    /// Provider and model exactly as the agent recorded them; `None` means unknown (never inferred from each other).
    pub provider: Option<String>,
    pub model: Option<String>,
}

impl Session {
    pub fn display_title(&self) -> &str {
        self.alias.as_deref().or(self.title.as_deref()).unwrap_or("(untitled)")
    }
}

/// Why a session cannot be resumed as-is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResumeIssue {
    /// No working directory could be recovered from trustworthy metadata.
    UnknownDirectory,
    /// The recorded directory no longer exists.
    MissingDirectory(PathBuf),
    /// The session file lives in an archive location the agent's own resume does not read.
    ArchivedSession,
    /// The session is attributed to a different account than the one claude-swap reports as active. Never launched.
    ProfileMismatch { owner: String, active: String },
    /// Ownership was not recorded, so a mismatch can be neither confirmed nor ruled out; the user must resolve it.
    UnknownOwnership { active: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub role: Role,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Assistant => "assistant",
        }
    }
}

/// Structured process launch description. Never a shell string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    pub title: String,
}

// ---- time helpers (UTC, std-only) ----

pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub(crate) fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Parses `YYYY-MM-DDTHH:MM:SS[.fff](Z|+HH:MM)` into Unix seconds.
pub fn parse_rfc3339(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !(b[10] == b'T' || b[10] == b' ') {
        return None;
    }
    let num = |a: usize, z: usize| s.get(a..z)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, se) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    let mut offset = 0;
    let rest = &s[19..];
    let rest = rest.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    if let Some(sign @ ('+' | '-')) = rest.chars().next() {
        let hh: i64 = rest.get(1..3)?.parse().ok()?;
        let mm: i64 = rest.get(4..6).and_then(|v| v.parse().ok()).unwrap_or(0);
        offset = (hh * 3600 + mm * 60) * if sign == '+' { 1 } else { -1 };
    }
    Some(days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + se - offset)
}

/// Formats Unix seconds as `YYYY-MM-DD HH:MM` (UTC).
pub fn format_utc(epoch: i64) -> String {
    let days = epoch.div_euclid(86400);
    let secs = epoch.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", secs / 3600, (secs % 3600) / 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_roundtrip() {
        let t = parse_rfc3339("2026-11-05T06:04:55.647Z").unwrap();
        assert_eq!(format_utc(t), "2026-11-05 06:04");
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339("1970-01-01T01:00:00+01:00"), Some(0));
        assert_eq!(parse_rfc3339("garbage"), None);
    }

    #[test]
    fn agent_parse() {
        assert_eq!(AgentId::parse("CODEX"), Some(AgentId::CODEX));
        assert_eq!(AgentId::parse("x"), Some(AgentId::new("x").unwrap()));
        assert_eq!(AgentId::parse("not valid!"), None);
    }
}
