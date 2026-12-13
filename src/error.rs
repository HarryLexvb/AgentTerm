use std::fmt;
use std::path::PathBuf;

/// Application error with actionable context.
#[derive(Debug)]
pub enum Error {
    Io { context: String, source: std::io::Error },
    Db(rusqlite::Error),
    Config(String),
    AgentMissing(&'static str),
    DirectoryMissing(PathBuf),
    Launch(String),
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io { context, source } => write!(f, "{context}: {source}"),
            Error::Db(e) => write!(f, "database error: {e}"),
            Error::Config(m) => write!(f, "configuration error: {m}"),
            Error::AgentMissing(a) => {
                write!(f, "{a} executable not found on PATH; install it or set [agents.<name>].executable in config.toml")
            }
            Error::DirectoryMissing(p) => write!(f, "directory does not exist: {}", p.display()),
            Error::Launch(m) => write!(f, "launch failed: {m}"),
            Error::Invalid(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Db(e)
    }
}

pub fn io_err(context: impl Into<String>) -> impl FnOnce(std::io::Error) -> Error {
    let context = context.into();
    move |source| Error::Io { context, source }
}
