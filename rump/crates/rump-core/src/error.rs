use std::path::PathBuf;

/// Convenience alias used across the crate.
pub type Result<T> = std::result::Result<T, RumpError>;

/// Top-level error type for the headless core.
#[derive(Debug, thiserror::Error)]
pub enum RumpError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("HTTP error: {0}")]
    Http(String),
    #[error("provider error: {0}")]
    Provider(String),
    #[error("authentication error: {0}")]
    Auth(String),
    #[error("audio error: {0}")]
    Audio(String),
    #[error("configuration error: {0}")]
    Config(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid request: {0}")]
    Invalid(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("daemon error: {0}")]
    Remote(String),
    #[error("daemon unavailable at {path}: {source}")]
    DaemonUnavailable {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}
