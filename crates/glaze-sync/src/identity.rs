//! Static X25519 device identity and peer metadata.

use std::net::SocketAddr;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroize;

use crate::error::SyncError;

/// Static X25519 identity for a GlazeClip device.
pub struct DeviceIdentity {
    pub device_id: String,
    secret: StaticSecret,
    public: PublicKey,
}

impl DeviceIdentity {
    /// Generates a fresh random X25519 keypair using OS CSPRNG (`getrandom`).
    pub fn generate(device_id: impl Into<String>) -> Result<Self, SyncError> {
        let mut raw = [0u8; 32];
        getrandom::getrandom(&mut raw)
            .map_err(|e| SyncError::Crypto(format!("getrandom failed: {e}")))?;
        let identity = Self::from_secret_bytes(device_id, raw);
        raw.zeroize();
        Ok(identity)
    }

    /// Reconstructs a `DeviceIdentity` from a persisted 32-byte static secret.
    pub fn from_secret_bytes(device_id: impl Into<String>, secret_bytes: [u8; 32]) -> Self {
        let secret = StaticSecret::from(secret_bytes);
        let public = PublicKey::from(&secret);
        Self {
            device_id: device_id.into(),
            secret,
            public,
        }
    }

    /// Returns a reference to the static secret for Diffie-Hellman key agreement.
    pub fn secret(&self) -> &StaticSecret {
        &self.secret
    }

    /// Returns the static X25519 public key.
    pub fn public(&self) -> PublicKey {
        self.public
    }

    /// Returns the raw 32-byte public key.
    pub fn public_key_bytes(&self) -> [u8; 32] {
        self.public.to_bytes()
    }

    /// Returns the URL-safe unpadded base64 encoding of the 32-byte public key.
    pub fn public_key_b64u(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.public.as_bytes())
    }

    /// Parses a URL-safe unpadded base64 public key into 32 bytes.
    pub fn parse_public_key_b64u(encoded: &str) -> Result<[u8; 32], SyncError> {
        let bytes = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|e| SyncError::Crypto(format!("invalid base64url public key: {e}")))?;
        bytes
            .try_into()
            .map_err(|_| SyncError::Crypto("public key must be exactly 32 bytes".to_string()))
    }
}

/// Pinned peer identity and known reachable endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerInfo {
    pub device_id: String,
    pub public_key: [u8; 32],
    pub endpoints: Vec<SocketAddr>,
}

impl PeerInfo {
    pub fn public_key_b64u(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.public_key)
    }
}
