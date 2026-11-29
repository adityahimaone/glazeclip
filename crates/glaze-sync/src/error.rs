//! Error types for `glaze-sync`.

use std::fmt;

/// Errors returned by pairing, transport, discovery, and sync operations.
#[derive(Debug)]
pub enum SyncError {
    Io(std::io::Error),
    Crypto(String),
    InvalidPin,
    RateLimited,
    OfferExpired,
    Protocol(String),
    FrameTooLarge { len: usize, max: usize },
    UnknownPeer(String),
    BlobHashMismatch { expected: String, actual: String },
    InvalidUri(String),
    InvalidCode(String),
    Mdns(String),
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Crypto(msg) => write!(f, "crypto error: {msg}"),
            Self::InvalidPin => write!(f, "invalid pairing PIN"),
            Self::RateLimited => write!(f, "pairing rate limit exceeded (max 3 attempts)"),
            Self::OfferExpired => write!(f, "pairing offer expired"),
            Self::Protocol(msg) => write!(f, "protocol error: {msg}"),
            Self::FrameTooLarge { len, max } => {
                write!(f, "frame length {len} exceeds maximum {max} bytes")
            }
            Self::UnknownPeer(id) => write!(f, "unknown peer: {id}"),
            Self::BlobHashMismatch { expected, actual } => {
                write!(
                    f,
                    "blob SHA-256 mismatch: expected {expected}, got {actual}"
                )
            }
            Self::InvalidUri(msg) => write!(f, "invalid pairing URI: {msg}"),
            Self::InvalidCode(msg) => write!(f, "invalid pairing code: {msg}"),
            Self::Mdns(msg) => write!(f, "mDNS error: {msg}"),
        }
    }
}

impl std::error::Error for SyncError {}

impl From<std::io::Error> for SyncError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}
