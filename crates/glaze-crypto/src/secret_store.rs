use std::sync::Mutex;

use zeroize::Zeroizing;

use crate::error::CryptoError;

/// Platform-agnostic abstraction over OS-backed secret storage (e.g., macOS Keychain
/// with Touch ID, Windows DPAPI / Windows Hello).
///
/// Implementations that invoke OS FFI live in `crates/glazeclip`; `glaze-crypto`
/// stays 100% pure Rust.
pub trait OsSecretStore: Send + Sync {
    /// Persists the 32-byte Master Key in the OS secret store.
    fn seal_master_key(&self, key: &[u8; 32]) -> Result<(), CryptoError>;

    /// Retrieves the 32-byte Master Key from the OS secret store, optionally
    /// presenting `prompt` for biometric/user verification.
    fn unseal_master_key(&self, prompt: &str) -> Result<Zeroizing<[u8; 32]>, CryptoError>;

    /// Removes any stored Master Key from the OS secret store.
    fn clear_master_key(&self) -> Result<(), CryptoError>;

    /// Returns `true` if biometric unlock is available on this device.
    fn is_biometric_available(&self) -> bool;
}

/// In-memory mock implementation of `OsSecretStore` for unit and integration tests.
#[derive(Default)]
pub struct MemorySecretStore {
    key: Mutex<Option<Zeroizing<[u8; 32]>>>,
    biometric_available: bool,
}

impl MemorySecretStore {
    /// Creates a new empty `MemorySecretStore`.
    pub fn new(biometric_available: bool) -> Self {
        Self {
            key: Mutex::new(None),
            biometric_available,
        }
    }
}

impl OsSecretStore for MemorySecretStore {
    fn seal_master_key(&self, key: &[u8; 32]) -> Result<(), CryptoError> {
        let mut guard = self
            .key
            .lock()
            .map_err(|_| CryptoError::SecretStore("mutex poisoned".to_string()))?;
        *guard = Some(Zeroizing::new(*key));
        Ok(())
    }

    fn unseal_master_key(&self, _prompt: &str) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
        let guard = self
            .key
            .lock()
            .map_err(|_| CryptoError::SecretStore("mutex poisoned".to_string()))?;
        guard
            .as_ref()
            .map(|k| Zeroizing::new(**k))
            .ok_or_else(|| CryptoError::SecretStore("no sealed master key found".to_string()))
    }

    fn clear_master_key(&self) -> Result<(), CryptoError> {
        let mut guard = self
            .key
            .lock()
            .map_err(|_| CryptoError::SecretStore("mutex poisoned".to_string()))?;
        *guard = None;
        Ok(())
    }

    fn is_biometric_available(&self) -> bool {
        self.biometric_available
    }
}
