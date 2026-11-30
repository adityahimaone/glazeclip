use std::fmt;

/// Errors returned by `glaze-crypto` operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CryptoError {
    /// Key derivation failed (invalid parameters or Argon2 error).
    KeyDerivation(String),
    /// OS CSPRNG failed to produce random bytes.
    Rng(String),
    /// AEAD encryption failed.
    Encryption(String),
    /// AEAD decryption or authentication tag verification failed.
    DecryptionFailed,
    /// Master password canary verification failed (wrong password or corrupted canary).
    InvalidMasterKey,
    /// Plaintext payload serialization or deserialization failed.
    Serialization(String),
    /// Vault session is locked; unlock before encrypting/decrypting.
    VaultLocked,
    /// Invalid password generator configuration.
    InvalidPasswordPolicy(String),
    /// OS secret store error (keychain / DPAPI / biometric).
    SecretStore(String),
    /// Invalid user-supplied cryptographic input (e.g., malformed recovery passkey).
    InvalidInput(String),
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::KeyDerivation(msg) => write!(f, "key derivation failed: {msg}"),
            Self::Rng(msg) => write!(f, "CSPRNG failure: {msg}"),
            Self::Encryption(msg) => write!(f, "encryption failed: {msg}"),
            Self::DecryptionFailed => write!(f, "decryption or authentication failed"),
            Self::InvalidMasterKey => write!(f, "invalid master key"),
            Self::Serialization(msg) => write!(f, "serialization error: {msg}"),
            Self::VaultLocked => write!(f, "vault is locked"),
            Self::InvalidPasswordPolicy(msg) => write!(f, "invalid password policy: {msg}"),
            Self::SecretStore(msg) => write!(f, "secret store error: {msg}"),
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
        }
    }
}

impl std::error::Error for CryptoError {}
