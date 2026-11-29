//! Windows DPAPI + Windows Hello secret store implementing `glaze_crypto::OsSecretStore`.

use std::path::{Path, PathBuf};

use glaze_crypto::{CryptoError, OsSecretStore};
use windows::Security::Credentials::KeyCredentialManager;
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};
use zeroize::Zeroizing;

/// Windows secret store backed by Win32 DPAPI (`CryptProtectData` / `CryptUnprotectData`)
/// with Windows Hello (`KeyCredentialManager`) availability detection.
pub struct WinSecretStore {
    blob_path: PathBuf,
}

impl WinSecretStore {
    /// Creates a new `WinSecretStore` persisting the DPAPI-protected master key in `data_dir`.
    pub fn new(data_dir: impl AsRef<Path>) -> Self {
        Self {
            blob_path: data_dir.as_ref().join("vault_master.dpapi"),
        }
    }

    fn protect_bytes(plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(plaintext.len())
                .map_err(|_| CryptoError::SecretStore("plaintext too large for DPAPI".into()))?,
            pbData: plaintext.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB::default();

        // SAFETY: `input` points to valid `plaintext` bytes for the duration of the call;
        // `output` is populated by DPAPI and freed via `LocalFree` below.
        unsafe {
            CryptProtectData(
                &input,
                windows::core::w!("GlazeClip Vault Master Key"),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
            .map_err(|e| CryptoError::SecretStore(format!("CryptProtectData failed: {e}")))?;

            let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
            let protected = slice.to_vec();
            let _ = LocalFree(HLOCAL(output.pbData.cast()));
            Ok(protected)
        }
    }

    fn unprotect_bytes(protected: &[u8]) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(protected.len())
                .map_err(|_| CryptoError::SecretStore("protected blob too large".into()))?,
            pbData: protected.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB::default();

        // SAFETY: `input` points to valid `protected` bytes; `output` is allocated by DPAPI,
        // copied into a `Zeroizing<Vec<u8>>`, zeroed in-place, and freed via `LocalFree`.
        unsafe {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
            .map_err(|e| CryptoError::SecretStore(format!("CryptUnprotectData failed: {e}")))?;

            let slice = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
            let plaintext = Zeroizing::new(slice.to_vec());
            for byte in slice.iter_mut() {
                std::ptr::write_volatile(byte, 0);
            }
            let _ = LocalFree(HLOCAL(output.pbData.cast()));
            Ok(plaintext)
        }
    }
}

impl OsSecretStore for WinSecretStore {
    fn seal_master_key(&self, key: &[u8; 32]) -> Result<(), CryptoError> {
        let protected = Self::protect_bytes(key)?;
        if let Some(parent) = self.blob_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                CryptoError::SecretStore(format!("failed to create secret store dir: {e}"))
            })?;
        }
        std::fs::write(&self.blob_path, &protected).map_err(|e| {
            CryptoError::SecretStore(format!("failed to write DPAPI key blob: {e}"))
        })?;
        Ok(())
    }

    fn unseal_master_key(&self, _prompt: &str) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
        let protected = std::fs::read(&self.blob_path)
            .map_err(|e| CryptoError::SecretStore(format!("failed to read DPAPI key blob: {e}")))?;
        let plaintext = Self::unprotect_bytes(&protected)?;
        if plaintext.len() != 32 {
            return Err(CryptoError::SecretStore(format!(
                "invalid unsealed master key length: {}",
                plaintext.len()
            )));
        }
        let mut key = Zeroizing::new([0u8; 32]);
        key.copy_from_slice(&plaintext);
        Ok(key)
    }

    fn clear_master_key(&self) -> Result<(), CryptoError> {
        if self.blob_path.exists() {
            std::fs::remove_file(&self.blob_path).map_err(|e| {
                CryptoError::SecretStore(format!("failed to remove DPAPI key blob: {e}"))
            })?;
        }
        Ok(())
    }

    fn is_biometric_available(&self) -> bool {
        KeyCredentialManager::IsSupportedAsync()
            .and_then(|op| op.get())
            .unwrap_or(false)
    }
}
