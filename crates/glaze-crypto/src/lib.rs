//! Pure-Rust cryptography and encrypted Vault primitives for GlazeClip.
//!
//! Zero OS GUI/Keychain/Win32 FFI lives in this crate. Platform-specific
//! implementations of [`OsSecretStore`] live in `crates/glazeclip`.

pub mod error;
pub mod kdf;
pub mod password;
pub mod recovery;
pub mod secret_store;
pub mod session;
pub mod vault;

pub use error::CryptoError;
pub use kdf::{
    create_canary, derive_master_key, generate_salt, verify_canary, Argon2Params, Canary, MasterKey,
};
pub use password::{PasswordGenerator, PasswordPolicy, MAX_PASSWORD_LEN, MIN_PASSWORD_LEN};
pub use recovery::{
    format_recovery_passkey, generate_recovery_passkey, is_recovery_passkey,
    parse_recovery_passkey, unwrap_master_key_with_passkey, wrap_master_key_with_passkey,
    RecoveryPasskeyWrap, RECOVERY_PASSKEY_PREFIX,
};
pub use secret_store::{MemorySecretStore, OsSecretStore};
pub use session::{VaultSession, DEFAULT_IDLE_TIMEOUT};
pub use vault::{
    decrypt_vault_item, encrypt_vault_item, EncryptedVaultRecord, VaultItemKind, VaultItemMeta,
    VaultItemPayload,
};

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use zeroize::Zeroizing;

    use super::*;

    fn fast_key(password: &[u8], salt: &[u8; 16]) -> MasterKey {
        derive_master_key(password, salt, Argon2Params::fast_for_tests())
            .expect("fast key derivation must succeed")
    }

    fn sample_meta() -> VaultItemMeta {
        VaultItemMeta {
            id: "item-001".to_string(),
            kind: VaultItemKind::Login,
            created_at: 1_700_000_000,
        }
    }

    fn sample_login_payload() -> VaultItemPayload {
        VaultItemPayload::Login {
            site: "github.com".to_string(),
            username: "octocat".to_string(),
            password: Zeroizing::new("s3cr3t-p@ss!".to_string()),
            url: "https://github.com/login".to_string(),
        }
    }

    #[test]
    fn default_argon2_params_derive_master_key_and_verify_canary() {
        let params = Argon2Params::default();
        assert_eq!(params.m_cost, 65_536);
        assert_eq!(params.t_cost, 3);
        assert_eq!(params.p_cost, 4);

        let salt = generate_salt().expect("salt generation");
        let key = derive_master_key(b"correct-horse-battery-staple", &salt, params)
            .expect("default argon2id derivation");
        let canary = create_canary(&key).expect("canary creation");
        verify_canary(&key, &canary).expect("canary must verify with same key");
    }

    #[test]
    fn wrong_master_password_fails_canary_and_decryption() {
        let salt = generate_salt().expect("salt");
        let right_key = fast_key(b"right-master-password", &salt);
        let wrong_key = fast_key(b"wrong-master-password", &salt);

        let canary = create_canary(&right_key).expect("canary");
        assert_eq!(
            verify_canary(&wrong_key, &canary),
            Err(CryptoError::InvalidMasterKey)
        );

        let meta = sample_meta();
        let payload = sample_login_payload();
        let record = encrypt_vault_item(&right_key, &meta, &payload).expect("encrypt");

        assert_eq!(
            decrypt_vault_item(&wrong_key, &record),
            Err(CryptoError::DecryptionFailed)
        );
    }

    #[test]
    fn encrypt_decrypt_roundtrip_all_variants_and_masked_preview() {
        let salt = generate_salt().expect("salt");
        let key = fast_key(b"master-pass", &salt);

        let cases = vec![
            (
                VaultItemMeta {
                    id: "login-1".into(),
                    kind: VaultItemKind::Login,
                    created_at: 100,
                },
                sample_login_payload(),
            ),
            (
                VaultItemMeta {
                    id: "api-1".into(),
                    kind: VaultItemKind::ApiKey,
                    created_at: 200,
                },
                VaultItemPayload::ApiKey {
                    service: "stripe".into(),
                    key: Zeroizing::new("sk_live_1234567890".into()),
                    environment: "production".into(),
                },
            ),
            (
                VaultItemMeta {
                    id: "note-1".into(),
                    kind: VaultItemKind::SecureNote,
                    created_at: 300,
                },
                VaultItemPayload::SecureNote {
                    body: Zeroizing::new("recovery codes: 1111-2222".into()),
                },
            ),
        ];

        for (meta, payload) in cases {
            assert_eq!(payload.masked_preview(), "••••••••");
            assert_eq!(payload.kind(), meta.kind);

            let encrypted = encrypt_vault_item(&key, &meta, &payload).expect("encrypt");
            let decrypted = decrypt_vault_item(&key, &encrypted).expect("decrypt");
            assert_eq!(decrypted, payload);
        }
    }

    #[test]
    fn flipped_ciphertext_bit_fails_decryption() {
        let salt = generate_salt().expect("salt");
        let key = fast_key(b"master-pass", &salt);
        let record =
            encrypt_vault_item(&key, &sample_meta(), &sample_login_payload()).expect("encrypt");

        let mut tampered = record.clone();
        tampered.ciphertext[0] ^= 0x01;
        assert_eq!(
            decrypt_vault_item(&key, &tampered),
            Err(CryptoError::DecryptionFailed)
        );
    }

    #[test]
    fn flipped_nonce_bit_fails_decryption() {
        let salt = generate_salt().expect("salt");
        let key = fast_key(b"master-pass", &salt);
        let record =
            encrypt_vault_item(&key, &sample_meta(), &sample_login_payload()).expect("encrypt");

        let mut tampered = record.clone();
        tampered.nonce[11] ^= 0x80;
        assert_eq!(
            decrypt_vault_item(&key, &tampered),
            Err(CryptoError::DecryptionFailed)
        );
    }

    #[test]
    fn swapped_id_kind_or_created_at_aad_fails_decryption() {
        let salt = generate_salt().expect("salt");
        let key = fast_key(b"master-pass", &salt);
        let record =
            encrypt_vault_item(&key, &sample_meta(), &sample_login_payload()).expect("encrypt");

        let mut swapped_id = record.clone();
        swapped_id.meta.id = "item-999".to_string();
        assert_eq!(
            decrypt_vault_item(&key, &swapped_id),
            Err(CryptoError::DecryptionFailed)
        );

        let mut swapped_kind = record.clone();
        swapped_kind.meta.kind = VaultItemKind::ApiKey;
        assert_eq!(
            decrypt_vault_item(&key, &swapped_kind),
            Err(CryptoError::DecryptionFailed)
        );

        let mut swapped_ts = record.clone();
        swapped_ts.meta.created_at += 1;
        assert_eq!(
            decrypt_vault_item(&key, &swapped_ts),
            Err(CryptoError::DecryptionFailed)
        );
    }

    #[test]
    fn vault_session_auto_locks_after_180s_and_rejects_decrypt() {
        let salt = generate_salt().expect("salt");
        let key = fast_key(b"session-pass", &salt);
        let meta = sample_meta();
        let payload = sample_login_payload();

        let t0 = Instant::now();
        let mut session = VaultSession::new();
        assert_eq!(session.idle_timeout(), Duration::from_secs(180));
        assert!(session.is_locked());

        session.unlock(key, t0);
        assert!(session.is_unlocked());

        let record = session
            .encrypt_item(t0 + Duration::from_secs(10), &meta, &payload)
            .expect("encrypt while unlocked");

        // Touch at t0 + 100s extends the 180s window.
        let t_touch = t0 + Duration::from_secs(100);
        session.touch(t_touch);
        assert!(!session.check_idle(t_touch + Duration::from_secs(179)));
        assert!(session.is_unlocked());

        let decrypted = session
            .decrypt_item(t_touch + Duration::from_secs(179), &record)
            .expect("decrypt before 180s idle");
        assert_eq!(decrypted, payload);

        // Now advance 180s past the last activity (t_touch + 179s).
        let t_expired = t_touch + Duration::from_secs(179) + Duration::from_secs(180);
        assert!(session.check_idle(t_expired));
        assert!(session.is_locked());

        assert_eq!(
            session.decrypt_item(t_expired, &record),
            Err(CryptoError::VaultLocked)
        );
    }

    #[test]
    fn vault_session_lock_now_immediately_locks() {
        let salt = generate_salt().expect("salt");
        let key = fast_key(b"lock-now-pass", &salt);
        let record =
            encrypt_vault_item(&key, &sample_meta(), &sample_login_payload()).expect("encrypt");

        let t0 = Instant::now();
        let mut session = VaultSession::new();
        session.unlock(key, t0);
        session.lock_now();

        assert!(session.is_locked());
        assert_eq!(
            session.decrypt_item(t0, &record),
            Err(CryptoError::VaultLocked)
        );
    }

    #[test]
    fn password_generator_length_and_character_class_invariants() {
        // Boundary lengths
        for len in [MIN_PASSWORD_LEN, 16, 32, MAX_PASSWORD_LEN] {
            let policy = PasswordPolicy {
                length: len,
                include_upper: true,
                include_lower: true,
                include_digits: true,
                include_symbols: true,
                exclude_ambiguous: false,
            };
            let pw = PasswordGenerator::generate(&policy).expect("generate");
            assert_eq!(pw.len(), len);
            assert!(pw.chars().any(|c| c.is_ascii_uppercase()));
            assert!(pw.chars().any(|c| c.is_ascii_lowercase()));
            assert!(pw.chars().any(|c| c.is_ascii_digit()));
            assert!(pw.chars().any(|c| !c.is_ascii_alphanumeric()));
        }

        // Exclude ambiguous characters (0, 1, O, I, l)
        let unambiguous_policy = PasswordPolicy {
            length: 64,
            include_upper: true,
            include_lower: true,
            include_digits: true,
            include_symbols: false,
            exclude_ambiguous: true,
        };
        let pw = PasswordGenerator::generate(&unambiguous_policy).expect("unambiguous");
        assert_eq!(pw.len(), 64);
        for forbidden in ['0', '1', 'O', 'I', 'l'] {
            assert!(
                !pw.contains(forbidden),
                "password should not contain ambiguous char {forbidden}"
            );
        }

        // Invalid lengths & empty classes rejected
        assert!(matches!(
            PasswordGenerator::generate(&PasswordPolicy {
                length: 7,
                ..Default::default()
            }),
            Err(CryptoError::InvalidPasswordPolicy(_))
        ));
        assert!(matches!(
            PasswordGenerator::generate(&PasswordPolicy {
                length: 65,
                ..Default::default()
            }),
            Err(CryptoError::InvalidPasswordPolicy(_))
        ));
        assert!(matches!(
            PasswordGenerator::generate(&PasswordPolicy {
                length: 16,
                include_upper: false,
                include_lower: false,
                include_digits: false,
                include_symbols: false,
                exclude_ambiguous: false,
            }),
            Err(CryptoError::InvalidPasswordPolicy(_))
        ));
    }

    #[test]
    fn memory_secret_store_seal_unseal_clear() {
        let store = MemorySecretStore::new(true);
        assert!(store.is_biometric_available());
        assert!(store.unseal_master_key("Unlock Vault").is_err());

        let key = [0x42u8; 32];
        store.seal_master_key(&key).expect("seal");
        let unsealed = store.unseal_master_key("Unlock Vault").expect("unseal");
        assert_eq!(*unsealed, key);

        store.clear_master_key().expect("clear");
        assert!(store.unseal_master_key("Unlock Vault").is_err());
    }
}
