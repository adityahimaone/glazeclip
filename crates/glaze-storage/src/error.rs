//! Storage error types.

use std::fmt;

/// Result alias for `glaze-storage` operations.
pub type Result<T> = std::result::Result<T, StorageError>;

/// Errors produced by `HistoryStore`, `VaultStore`, or `BlobManager`.
#[derive(Debug)]
pub enum StorageError {
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    Json(serde_json::Error),
    PngDecode(png::DecodingError),
    PngEncode(png::EncodingError),
    InvalidInput(String),
    NotFound(String),
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(e) => write!(f, "sqlite error: {e}"),
            Self::Io(e) => write!(f, "io error: {e}"),
            Self::Json(e) => write!(f, "json error: {e}"),
            Self::PngDecode(e) => write!(f, "png decode error: {e}"),
            Self::PngEncode(e) => write!(f, "png encode error: {e}"),
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            Self::NotFound(msg) => write!(f, "not found: {msg}"),
        }
    }
}

impl std::error::Error for StorageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sqlite(e) => Some(e),
            Self::Io(e) => Some(e),
            Self::Json(e) => Some(e),
            Self::PngDecode(e) => Some(e),
            Self::PngEncode(e) => Some(e),
            Self::InvalidInput(_) | Self::NotFound(_) => None,
        }
    }
}

impl From<rusqlite::Error> for StorageError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sqlite(value)
    }
}

impl From<std::io::Error> for StorageError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<serde_json::Error> for StorageError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

impl From<png::DecodingError> for StorageError {
    fn from(value: png::DecodingError) -> Self {
        Self::PngDecode(value)
    }
}

impl From<png::EncodingError> for StorageError {
    fn from(value: png::EncodingError) -> Self {
        Self::PngEncode(value)
    }
}
