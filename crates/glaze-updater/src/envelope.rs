//! Oyenza Signed Envelope (ADR-004): Ed25519 manifest verification before JSON payload parsing.

use std::collections::HashMap;

use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::error::UpdateError;

/// Embedded Ed25519 public key list (1 active + 1 offline spare).
pub const EMBEDDED_UPDATE_KEYS: &str = include_str!("../data/update-keys.txt");

/// Canonical GitHub Releases signed manifest URL (follows HTTPS redirect to latest release).
pub const DEFAULT_MANIFEST_URL: &str =
    "https://github.com/adityahimaone/glazeclip/releases/latest/download/latest.json";

/// Outer signed envelope JSON:
/// `{"payload": "<exact-utf8-json-string>", "signature": "<base64-64B-ed25519>", "key": "<16-hex-key-id>"}`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedEnvelope {
    pub payload: String,
    pub signature: String,
    pub key: String,
}

/// Verified inner release payload (`schema == 1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleasePayload {
    pub schema: u32,
    pub version: String,
    pub headline: String,
    #[serde(alias = "notes")]
    pub notes_url: String,
    pub mac: Option<DownloadAsset>,
    pub windows: Option<DownloadAsset>,
}

/// Result of verifying a signed release manifest against `current_version`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestCheckResult {
    /// A strictly newer version is available and cryptographically verified.
    UpdateAvailable(ReleasePayload),
    /// The running app is already on the latest signed release version.
    UpToDate { current: String, latest: String },
}

/// Platform-specific release download metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadAsset {
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

/// Simple `MAJOR.MINOR.PATCH` semantic version for downgrade protection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl SemVer {
    /// Parses `"MAJOR.MINOR.PATCH"` (optional leading `'v'`).
    pub fn parse(input: &str) -> Result<Self, UpdateError> {
        let trimmed = input.trim().strip_prefix('v').unwrap_or(input.trim());
        let mut parts = trimmed.split('.');
        let major = parts
            .next()
            .ok_or_else(|| UpdateError::InvalidVersion(input.to_string()))?
            .parse::<u64>()
            .map_err(|_| UpdateError::InvalidVersion(input.to_string()))?;
        let minor = parts
            .next()
            .ok_or_else(|| UpdateError::InvalidVersion(input.to_string()))?
            .parse::<u64>()
            .map_err(|_| UpdateError::InvalidVersion(input.to_string()))?;
        let patch = parts
            .next()
            .ok_or_else(|| UpdateError::InvalidVersion(input.to_string()))?
            .parse::<u64>()
            .map_err(|_| UpdateError::InvalidVersion(input.to_string()))?;
        if parts.next().is_some() {
            return Err(UpdateError::InvalidVersion(input.to_string()));
        }
        Ok(Self {
            major,
            minor,
            patch,
        })
    }
}

/// Collection of trusted Ed25519 verifying keys indexed by 16-hex key ID.
#[derive(Debug, Clone, Default)]
pub struct PublicKeyRing {
    keys: HashMap<String, VerifyingKey>,
}

impl PublicKeyRing {
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads the embedded `data/update-keys.txt` keyring.
    pub fn load_embedded() -> Result<Self, UpdateError> {
        Self::parse_text(EMBEDDED_UPDATE_KEYS)
    }

    /// Parses `<16-hex-key-id> <base64-32B-ed25519-key>` lines (ignoring blank lines and `#` comments).
    pub fn parse_text(text: &str) -> Result<Self, UpdateError> {
        let mut ring = Self::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut parts = trimmed.split_whitespace();
            let key_id = parts
                .next()
                .ok_or_else(|| UpdateError::InvalidEnvelope("missing key id".into()))?;
            let b64 = parts
                .next()
                .ok_or_else(|| UpdateError::InvalidEnvelope("missing base64 key".into()))?;
            if key_id.len() != 16 || !key_id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(UpdateError::InvalidEnvelope(format!(
                    "key id must be 16 hex chars: {key_id}"
                )));
            }
            let raw = BASE64_STD
                .decode(b64)
                .map_err(|e| UpdateError::InvalidEnvelope(format!("invalid key base64: {e}")))?;
            let arr: [u8; 32] = raw
                .try_into()
                .map_err(|_| UpdateError::InvalidEnvelope("Ed25519 key must be 32 bytes".into()))?;
            let vk = VerifyingKey::from_bytes(&arr)
                .map_err(|e| UpdateError::InvalidEnvelope(format!("invalid Ed25519 key: {e}")))?;
            ring.insert(key_id.to_ascii_lowercase(), vk);
        }
        Ok(ring)
    }

    /// Inserts a verifying key for a 16-hex key ID.
    pub fn insert(&mut self, key_id: String, key: VerifyingKey) {
        self.keys.insert(key_id.to_ascii_lowercase(), key);
    }

    /// Returns the number of loaded keys.
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn get(&self, key_id: &str) -> Option<&VerifyingKey> {
        self.keys.get(&key_id.to_ascii_lowercase())
    }
}

/// Verifies an Oyenza Signed Envelope over `payload.as_bytes()` BEFORE parsing the inner `ReleasePayload`,
/// returning [`ManifestCheckResult::UpToDate`] when `offered == current` and rejecting strict downgrades.
pub fn verify_manifest_status(
    raw_json: &str,
    keys: &PublicKeyRing,
    current_version: &str,
) -> Result<ManifestCheckResult, UpdateError> {
    let envelope: SignedEnvelope = serde_json::from_str(raw_json)
        .map_err(|e| UpdateError::InvalidEnvelope(format!("outer JSON parse failed: {e}")))?;

    let verifying_key = keys
        .get(&envelope.key)
        .ok_or_else(|| UpdateError::UnknownKeyId(envelope.key.clone()))?;

    let sig_bytes = BASE64_STD
        .decode(&envelope.signature)
        .map_err(|_| UpdateError::InvalidSignature)?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| UpdateError::InvalidSignature)?;
    let signature = Signature::from_bytes(&sig_arr);

    // Cryptographically verify exact UTF-8 payload bytes BEFORE parsing inner JSON.
    verifying_key
        .verify(envelope.payload.as_bytes(), &signature)
        .map_err(|_| UpdateError::InvalidSignature)?;

    let payload: ReleasePayload = serde_json::from_str(&envelope.payload)
        .map_err(|e| UpdateError::InvalidPayload(format!("inner JSON parse failed: {e}")))?;

    if payload.schema != 1 {
        return Err(UpdateError::UnsupportedSchema(payload.schema));
    }

    require_https(&payload.notes_url)?;
    if let Some(mac) = &payload.mac {
        require_https(&mac.url)?;
    }
    if let Some(win) = &payload.windows {
        require_https(&win.url)?;
    }

    let current_ver = SemVer::parse(current_version)?;
    let offered_ver = SemVer::parse(&payload.version)?;
    if offered_ver < current_ver {
        return Err(UpdateError::DowngradeRejected {
            current: current_version.to_string(),
            offered: payload.version,
        });
    }
    if offered_ver == current_ver {
        return Ok(ManifestCheckResult::UpToDate {
            current: current_version.to_string(),
            latest: payload.version,
        });
    }

    Ok(ManifestCheckResult::UpdateAvailable(payload))
}

/// Verifies an Oyenza Signed Envelope over `payload.as_bytes()` BEFORE parsing the inner `ReleasePayload`.
///
/// Enforces:
/// - Known 16-hex key ID in `keys`
/// - Valid 64-byte Ed25519 signature over `envelope.payload.as_bytes()`
/// - `schema == 1`
/// - Valid semver `version` strictly greater than `current_version` (blocks downgrades/replays)
/// - `https://` URLs on `notes_url`, `mac.url`, and `windows.url`
pub fn verify_manifest(
    raw_json: &str,
    keys: &PublicKeyRing,
    current_version: &str,
) -> Result<ReleasePayload, UpdateError> {
    match verify_manifest_status(raw_json, keys, current_version)? {
        ManifestCheckResult::UpdateAvailable(payload) => Ok(payload),
        ManifestCheckResult::UpToDate { current, latest } => Err(UpdateError::DowngradeRejected {
            current,
            offered: latest,
        }),
    }
}

fn require_https(url: &str) -> Result<(), UpdateError> {
    if url.starts_with("https://") {
        Ok(())
    } else {
        Err(UpdateError::InsecureUrl(url.to_string()))
    }
}
