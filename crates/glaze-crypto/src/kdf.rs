use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    XChaCha20Poly1305, XNonce,
};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::error::CryptoError;

const CANARY_PLAINTEXT: &[u8] = b"glazeclip-vault-canary-v1";
const CANARY_AAD: &[u8] = b"glazeclip-vault-canary-aad-v1";

/// 256-bit Master Key derived from the user's Master Password via Argon2id.
///
/// Automatically zeroized on drop. Does not implement `Clone` or `Debug`
/// exposing key material.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct MasterKey(pub Zeroizing<[u8; 32]>);

impl MasterKey {
    /// Constructs a `MasterKey` from raw 32-byte key material.
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    /// Returns a read-only reference to the 32-byte key material.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl std::fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MasterKey([REDACTED])")
    }
}

/// Argon2id KDF parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Argon2Params {
    /// Memory cost in KiB (default: 65536 KiB = 64 MiB).
    pub m_cost: u32,
    /// Time cost / iterations (default: 3).
    pub t_cost: u32,
    /// Parallelism / lanes (default: 4).
    pub p_cost: u32,
}

impl Default for Argon2Params {
    fn default() -> Self {
        Self {
            m_cost: 65_536,
            t_cost: 3,
            p_cost: 4,
        }
    }
}

impl Argon2Params {
    /// Fast, low-memory parameters intended strictly for unit/integration tests.
    pub const fn fast_for_tests() -> Self {
        Self {
            m_cost: 256,
            t_cost: 1,
            p_cost: 1,
        }
    }
}

/// Generates a fresh 16-byte random salt from the OS CSPRNG.
pub fn generate_salt() -> Result<[u8; 16], CryptoError> {
    let mut salt = [0u8; 16];
    getrandom::getrandom(&mut salt).map_err(|e| CryptoError::Rng(e.to_string()))?;
    Ok(salt)
}

/// Derives a 256-bit `MasterKey` using Argon2id.
pub fn derive_master_key(
    password: &[u8],
    salt: &[u8; 16],
    params: Argon2Params,
) -> Result<MasterKey, CryptoError> {
    let argon_params = Params::new(params.m_cost, params.t_cost, params.p_cost, Some(32))
        .map_err(|e| CryptoError::KeyDerivation(e.to_string()))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, argon_params);

    let mut key_bytes = Zeroizing::new([0u8; 32]);
    argon2
        .hash_password_into(password, salt, &mut *key_bytes)
        .map_err(|e| CryptoError::KeyDerivation(e.to_string()))?;

    Ok(MasterKey(key_bytes))
}

/// Encrypted canary blob stored alongside the vault salt to verify a Master Password
/// immediately upon unlock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Canary {
    pub nonce: [u8; 24],
    pub ciphertext: Vec<u8>,
}

/// Creates a key-verification canary encrypted with `XChaCha20Poly1305`.
pub fn create_canary(key: &MasterKey) -> Result<Canary, CryptoError> {
    let cipher = XChaCha20Poly1305::new(key.as_bytes().into());
    let mut nonce = [0u8; 24];
    getrandom::getrandom(&mut nonce).map_err(|e| CryptoError::Rng(e.to_string()))?;

    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: CANARY_PLAINTEXT,
                aad: CANARY_AAD,
            },
        )
        .map_err(|e| CryptoError::Encryption(e.to_string()))?;

    Ok(Canary { nonce, ciphertext })
}

/// Verifies a `MasterKey` against a previously created `Canary`.
///
/// Returns `Err(CryptoError::InvalidMasterKey)` if the key is wrong or the canary was tampered with.
pub fn verify_canary(key: &MasterKey, canary: &Canary) -> Result<(), CryptoError> {
    let cipher = XChaCha20Poly1305::new(key.as_bytes().into());
    let plaintext = cipher
        .decrypt(
            XNonce::from_slice(&canary.nonce),
            Payload {
                msg: &canary.ciphertext,
                aad: CANARY_AAD,
            },
        )
        .map_err(|_| CryptoError::InvalidMasterKey)?;

    if plaintext.as_slice() == CANARY_PLAINTEXT {
        Ok(())
    } else {
        Err(CryptoError::InvalidMasterKey)
    }
}
