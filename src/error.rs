use std::path::PathBuf;

/// Library error type. Each variant maps to a process exit code via [`Error::exit_code`].
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// NVML could not be loaded or initialized (no driver, library, or permission).
    #[error("{reason}: {hint}")]
    NvmlUnavailable { reason: String, hint: String },

    /// The arguments were well-formed but don't make sense for this machine.
    #[error("{0}")]
    Usage(String),

    #[error("NVML call failed: {0}")]
    Nvml(#[from] nvml_wrapper::error::NvmlError),

    #[error("could not read mock fixture {path}: {source}")]
    FixtureIo {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("invalid mock fixture {path}: {source}")]
    FixtureParse {
        path: PathBuf,
        source: serde_json::Error,
    },

    #[error(transparent)]
    Json(#[from] serde_json::Error),

    #[error("database {path}: {source}")]
    Db {
        path: PathBuf,
        source: rusqlite::Error,
    },

    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

impl Error {
    pub fn exit_code(&self) -> u8 {
        match self {
            Error::NvmlUnavailable { .. } => crate::exit::NVML_UNAVAILABLE,
            Error::Usage(_) => crate::exit::USAGE,
            _ => crate::exit::RUNTIME,
        }
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
