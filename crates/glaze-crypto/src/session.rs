use std::time::{Duration, Instant};

use crate::{
    error::CryptoError,
    kdf::MasterKey,
    recovery::{generate_recovery_passkey, wrap_master_key_with_passkey, RecoveryPasskeyWrap},
    vault::{
        decrypt_vault_item, encrypt_vault_item, EncryptedVaultRecord, VaultItemMeta,
        VaultItemPayload,
    },
};

/// Default vault auto-lock idle timeout (3 minutes).
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(180);

/// State of the in-memory vault session.
enum SessionState {
    Locked,
    Unlocked {
        key: MasterKey,
        last_activity: Instant,
    },
}

/// In-memory Vault session state machine with automatic idle-timeout locking.
///
/// Dropping or locking the session immediately drops and zeroizes the `MasterKey`.
pub struct VaultSession {
    state: SessionState,
    idle_timeout: Duration,
}

impl Default for VaultSession {
    fn default() -> Self {
        Self::new()
    }
}

impl VaultSession {
    /// Creates a new locked `VaultSession` with the default 180-second idle timeout.
    pub fn new() -> Self {
        Self::with_timeout(DEFAULT_IDLE_TIMEOUT)
    }

    /// Creates a new locked `VaultSession` with a custom idle timeout.
    pub fn with_timeout(idle_timeout: Duration) -> Self {
        Self {
            state: SessionState::Locked,
            idle_timeout,
        }
    }

    /// Returns the configured idle timeout.
    pub fn idle_timeout(&self) -> Duration {
        self.idle_timeout
    }

    /// Returns `true` if the vault is currently unlocked.
    pub fn is_unlocked(&self) -> bool {
        matches!(self.state, SessionState::Unlocked { .. })
    }

    /// Returns `true` if the vault is currently locked.
    pub fn is_locked(&self) -> bool {
        !self.is_unlocked()
    }

    /// Transitions the session to `Unlocked` with the given `MasterKey`.
    pub fn unlock(&mut self, key: MasterKey, now: Instant) {
        self.state = SessionState::Unlocked {
            key,
            last_activity: now,
        };
    }

    /// Refreshes the last-activity timestamp if the session is unlocked.
    pub fn touch(&mut self, now: Instant) {
        if let SessionState::Unlocked { last_activity, .. } = &mut self.state {
            *last_activity = now;
        }
    }

    /// Checks whether the idle timeout has elapsed at `now`.
    ///
    /// If `elapsed >= idle_timeout`, immediately locks the session (dropping and zeroizing
    /// `MasterKey`) and returns `true`. Returns `false` if still unlocked or already locked.
    pub fn check_idle(&mut self, now: Instant) -> bool {
        let expired = match &self.state {
            SessionState::Locked => false,
            SessionState::Unlocked { last_activity, .. } => {
                now.saturating_duration_since(*last_activity) >= self.idle_timeout
            }
        };

        if expired {
            self.lock_now();
            true
        } else {
            false
        }
    }

    /// Immediately locks the vault and drops/zeroizes the `MasterKey`.
    /// Intended for OS sleep, screen-lock, or explicit user lock actions.
    pub fn lock_now(&mut self) {
        self.state = SessionState::Locked;
    }

    /// Encrypts a vault item if the session is unlocked and not idle-expired.
    pub fn encrypt_item(
        &mut self,
        now: Instant,
        meta: &VaultItemMeta,
        payload: &VaultItemPayload,
    ) -> Result<EncryptedVaultRecord, CryptoError> {
        self.check_idle(now);
        match &mut self.state {
            SessionState::Locked => Err(CryptoError::VaultLocked),
            SessionState::Unlocked { key, last_activity } => {
                *last_activity = now;
                encrypt_vault_item(key, meta, payload)
            }
        }
    }

    /// Decrypts a vault item if the session is unlocked and not idle-expired.
    pub fn decrypt_item(
        &mut self,
        now: Instant,
        record: &EncryptedVaultRecord,
    ) -> Result<VaultItemPayload, CryptoError> {
        self.check_idle(now);
        match &mut self.state {
            SessionState::Locked => Err(CryptoError::VaultLocked),
            SessionState::Unlocked { key, last_activity } => {
                *last_activity = now;
                decrypt_vault_item(key, record)
            }
        }
    }

    /// Generates a fresh offline Recovery Passkey (`glaze-pk-…`) and AEAD-wraps the active
    /// Vault `MasterKey` under it. Returns `(recovery_passkey_string, encrypted_wrap)`.
    pub fn generate_recovery_passkey_wrap(
        &mut self,
        now: Instant,
    ) -> Result<(zeroize::Zeroizing<String>, RecoveryPasskeyWrap), CryptoError> {
        self.check_idle(now);
        match &mut self.state {
            SessionState::Locked => Err(CryptoError::VaultLocked),
            SessionState::Unlocked { key, last_activity } => {
                *last_activity = now;
                let passkey = generate_recovery_passkey()?;
                let wrap = wrap_master_key_with_passkey(key, &passkey)?;
                Ok((passkey, wrap))
            }
        }
    }
}
