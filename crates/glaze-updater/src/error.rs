//! Error types for `glaze-updater`.

use std::fmt;

/// Errors returned during manifest verification, download, scheduling, or install staging.
#[derive(Debug)]
pub enum UpdateError {
    InvalidEnvelope(String),
    UnknownKeyId(String),
    InvalidSignature,
    InvalidPayload(String),
    UnsupportedSchema(u32),
    InvalidVersion(String),
    DowngradeRejected { current: String, offered: String },
    InsecureUrl(String),
    Http(String),
    SizeMismatch { expected: u64, actual: u64 },
    Sha256Mismatch { expected: String, actual: String },
    Io(std::io::Error),
    Platform(String),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidEnvelope(msg) => write!(f, "invalid signed envelope: {msg}"),
            Self::UnknownKeyId(id) => write!(f, "unknown signing key ID: {id}"),
            Self::InvalidSignature => write!(f, "Ed25519 signature verification failed"),
            Self::InvalidPayload(msg) => write!(f, "invalid release payload: {msg}"),
            Self::UnsupportedSchema(s) => write!(f, "unsupported manifest schema: {s}"),
            Self::InvalidVersion(v) => write!(f, "invalid semver version: {v}"),
            Self::DowngradeRejected { current, offered } => {
                write!(
                    f,
                    "version downgrade/replay rejected: current {current} >= offered {offered}"
                )
            }
            Self::InsecureUrl(url) => write!(f, "non-HTTPS URL rejected: {url}"),
            Self::Http(msg) => write!(f, "HTTP transport error: {msg}"),
            Self::SizeMismatch { expected, actual } => {
                write!(
                    f,
                    "download size mismatch: expected {expected}, got {actual}"
                )
            }
            Self::Sha256Mismatch { expected, actual } => {
                write!(
                    f,
                    "download SHA-256 mismatch: expected {expected}, got {actual}"
                )
            }
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Platform(msg) => write!(f, "platform staging error: {msg}"),
        }
    }
}

impl std::error::Error for UpdateError {}

impl From<std::io::Error> for UpdateError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}
