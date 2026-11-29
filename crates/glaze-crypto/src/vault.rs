use std::fmt;

use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    XChaCha20Poly1305, XNonce,
};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::{error::CryptoError, kdf::MasterKey};

/// Discriminant for encrypted vault items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultItemKind {
    Login,
    ApiKey,
    SecureNote,
}

impl fmt::Display for VaultItemKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Login => f.write_str("login"),
            Self::ApiKey => f.write_str("api_key"),
            Self::SecureNote => f.write_str("secure_note"),
        }
    }
}

/// Unencrypted metadata bound to the ciphertext via AEAD Associated Data (AAD).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultItemMeta {
    pub id: String,
    pub kind: VaultItemKind,
    pub created_at: i64,
}

impl VaultItemMeta {
    /// Builds the canonical AAD string binding `id`, `kind`, and `created_at` to the ciphertext.
    pub fn aad(&self) -> String {
        format!(
            "glazeclip-vault-v1:{}:{}:{}",
            self.id, self.kind, self.created_at
        )
    }
}

mod serde_zeroizing_string {
    use serde::{Deserialize, Deserializer, Serializer};
    use zeroize::Zeroizing;

    pub fn serialize<S>(value: &Zeroizing<String>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(value.as_str())
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Zeroizing<String>, D::Error>
    where
        D: Deserializer<'de>,
    {
        String::deserialize(deserializer).map(Zeroizing::new)
    }
}

/// Decrypted vault item payload. All secret fields are wrapped in `Zeroizing<String>`
/// and the entire enum is zeroized on drop.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VaultItemPayload {
    Login {
        site: String,
        username: String,
        #[serde(with = "serde_zeroizing_string")]
        password: Zeroizing<String>,
        url: String,
    },
    ApiKey {
        service: String,
        #[serde(with = "serde_zeroizing_string")]
        key: Zeroizing<String>,
        environment: String,
    },
    SecureNote {
        #[serde(with = "serde_zeroizing_string")]
        body: Zeroizing<String>,
    },
}

impl VaultItemPayload {
    /// Always returns a masked preview string so secret material never leaks into UI lists or logs.
    pub const fn masked_preview(&self) -> &'static str {
        "••••••••"
    }

    /// Returns the `VaultItemKind` corresponding to this payload variant.
    pub const fn kind(&self) -> VaultItemKind {
        match self {
            Self::Login { .. } => VaultItemKind::Login,
            Self::ApiKey { .. } => VaultItemKind::ApiKey,
            Self::SecureNote { .. } => VaultItemKind::SecureNote,
        }
    }
}

impl fmt::Debug for VaultItemPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Login {
                site,
                username,
                url,
                ..
            } => f
                .debug_struct("Login")
                .field("site", site)
                .field("username", username)
                .field("password", &"[REDACTED]")
                .field("url", url)
                .finish(),
            Self::ApiKey {
                service,
                environment,
                ..
            } => f
                .debug_struct("ApiKey")
                .field("service", service)
                .field("key", &"[REDACTED]")
                .field("environment", environment)
                .finish(),
            Self::SecureNote { .. } => f
                .debug_struct("SecureNote")
                .field("body", &"[REDACTED]")
                .finish(),
        }
    }
}

/// Encrypted vault record ready for persistence in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedVaultRecord {
    pub meta: VaultItemMeta,
    pub nonce: [u8; 24],
    pub ciphertext: Vec<u8>,
}

/// Encrypts a `VaultItemPayload` with `XChaCha20Poly1305` using a fresh 24-byte CSPRNG nonce
/// and binds `meta` via AEAD AAD (`glazeclip-vault-v1:{id}:{kind}:{created_at}`).
pub fn encrypt_vault_item(
    key: &MasterKey,
    meta: &VaultItemMeta,
    payload: &VaultItemPayload,
) -> Result<EncryptedVaultRecord, CryptoError> {
    let mut plaintext = Zeroizing::new(
        serde_json::to_vec(payload).map_err(|e| CryptoError::Serialization(e.to_string()))?,
    );

    let mut nonce = [0u8; 24];
    getrandom::getrandom(&mut nonce).map_err(|e| CryptoError::Rng(e.to_string()))?;

    let aad = meta.aad();
    let cipher = XChaCha20Poly1305::new(key.as_bytes().into());
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: plaintext.as_slice(),
                aad: aad.as_bytes(),
            },
        )
        .map_err(|e| CryptoError::Encryption(e.to_string()))?;

    plaintext.zeroize();

    Ok(EncryptedVaultRecord {
        meta: meta.clone(),
        nonce,
        ciphertext,
    })
}

/// Decrypts an `EncryptedVaultRecord` and verifies its AEAD tag and metadata AAD.
pub fn decrypt_vault_item(
    key: &MasterKey,
    record: &EncryptedVaultRecord,
) -> Result<VaultItemPayload, CryptoError> {
    let aad = record.meta.aad();
    let cipher = XChaCha20Poly1305::new(key.as_bytes().into());
    let plaintext = Zeroizing::new(
        cipher
            .decrypt(
                XNonce::from_slice(&record.nonce),
                Payload {
                    msg: &record.ciphertext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| CryptoError::DecryptionFailed)?,
    );

    serde_json::from_slice(plaintext.as_slice())
        .map_err(|e| CryptoError::Serialization(e.to_string()))
}
