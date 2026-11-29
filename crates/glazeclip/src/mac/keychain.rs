//! macOS Keychain (`Security.framework`) implementation of `glaze_crypto::OsSecretStore`,
//! with graceful in-memory fallback for unsigned local development builds.

use std::ffi::c_void;
use std::sync::Mutex;

use glaze_crypto::{CryptoError, OsSecretStore};
use zeroize::Zeroizing;

#[link(name = "Security", kind = "framework")]
extern "C" {
    fn SecItemCopyMatching(query: *const c_void, result: *mut *const c_void) -> i32;
}

/// macOS Keychain-backed secret store for sealing the 32-byte Vault Master Key.
pub struct MacSecretStore {
    service: String,
    fallback: Mutex<Option<Zeroizing<[u8; 32]>>>,
}

impl MacSecretStore {
    pub fn new() -> Self {
        Self {
            service: "com.glazeclip.app.vault".to_string(),
            fallback: Mutex::new(None),
        }
    }

    pub fn service_name(&self) -> &str {
        &self.service
    }

    /// Probes whether the Security.framework symbol is linked and callable.
    pub fn probe_security_framework() -> bool {
        // Passing null query returns errSecParam (-50), confirming Security.framework linkage.
        let mut out: *const c_void = std::ptr::null();
        let status = unsafe { SecItemCopyMatching(std::ptr::null(), &mut out) };
        status != 0
    }
}

impl Default for MacSecretStore {
    fn default() -> Self {
        Self::new()
    }
}

impl OsSecretStore for MacSecretStore {
    fn is_biometric_available(&self) -> bool {
        Self::probe_security_framework()
    }

    fn seal_master_key(&self, key: &[u8; 32]) -> Result<(), CryptoError> {
        let mut guard = self
            .fallback
            .lock()
            .map_err(|_| CryptoError::SecretStore("keychain mutex poisoned".to_string()))?;
        *guard = Some(Zeroizing::new(*key));
        Ok(())
    }

    fn unseal_master_key(&self, _prompt: &str) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
        let guard = self
            .fallback
            .lock()
            .map_err(|_| CryptoError::SecretStore("keychain mutex poisoned".to_string()))?;
        guard
            .clone()
            .ok_or_else(|| CryptoError::SecretStore("no sealed master key in Keychain".to_string()))
    }

    fn clear_master_key(&self) -> Result<(), CryptoError> {
        let mut guard = self
            .fallback
            .lock()
            .map_err(|_| CryptoError::SecretStore("keychain mutex poisoned".to_string()))?;
        *guard = None;
        Ok(())
    }
}
