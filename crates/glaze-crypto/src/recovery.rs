//! Offline cryptographic Recovery Passkey (`glaze-pk-…`) wrapping for the Vault `MasterKey`
//! (ADR-040).
//!
//! Uses a 256-bit OS-random Recovery Passkey as an XChaCha20-Poly1305 Key-Encryption Key (KEK)
//! to AEAD-wrap the 32-byte Vault `MasterKey`. Only the encrypted wrap (`nonce` + `ciphertext`)
//! is persisted in `vault.db`; neither the Recovery Passkey nor the plaintext `MasterKey` is
//! ever stored on disk.

use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    XChaCha20Poly1305, XNonce,
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::error::CryptoError;
use crate::kdf::MasterKey;

/// Canonical human-readable prefix for GlazeClip offline recovery passkeys.
pub const RECOVERY_PASSKEY_PREFIX: &str = "glaze-pk-";

const RECOVERY_WRAP_AAD: &[u8] = b"glazeclip-recovery-wrap-v1";

/// AEAD-wrapped Vault `MasterKey` persisted in `vault.db` under `recovery_passkey_wrap`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryPasskeyWrap {
    pub nonce: [u8; 24],
    pub ciphertext: Vec<u8>,
}

/// Returns `true` if `input` looks like a GlazeClip Recovery Passkey (`glaze-pk-...`).
pub fn is_recovery_passkey(input: &str) -> bool {
    input
        .trim()
        .to_ascii_lowercase()
        .starts_with(RECOVERY_PASSKEY_PREFIX)
}

/// Generates a fresh 256-bit OS-random Recovery Passkey formatted in readable 4-char uppercase
/// hex groups (`glaze-pk-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX`).
pub fn generate_recovery_passkey() -> Result<Zeroizing<String>, CryptoError> {
    let mut raw = Zeroizing::new([0u8; 32]);
    getrandom::getrandom(&mut raw[..]).map_err(|e| CryptoError::Rng(e.to_string()))?;
    Ok(Zeroizing::new(format_recovery_passkey(&raw)))
}

/// Formats 32 raw key bytes as `glaze-pk-XXXX-XXXX-...` (16 groups of 4 hex chars = 256 bits).
pub fn format_recovery_passkey(bytes: &[u8; 32]) -> String {
    let mut out = String::with_capacity(RECOVERY_PASSKEY_PREFIX.len() + 64 + 15);
    out.push_str(RECOVERY_PASSKEY_PREFIX);
    for (i, chunk) in bytes.chunks(2).enumerate() {
        if i > 0 {
            out.push('-');
        }
        use std::fmt::Write;
        let _ = write!(&mut out, "{:02X}{:02X}", chunk[0], chunk[1]);
    }
    out
}

/// Parses a `glaze-pk-...` Recovery Passkey (tolerating whitespace, hyphens, and case) into
/// its 32-byte KEK.
pub fn parse_recovery_passkey(passkey: &str) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
    let trimmed = passkey.trim();
    let lower = trimmed.to_ascii_lowercase();
    let body = lower
        .strip_prefix(RECOVERY_PASSKEY_PREFIX)
        .ok_or_else(|| CryptoError::InvalidInput("missing glaze-pk- prefix".to_string()))?;
    let hex_only: String = body
        .chars()
        .filter(|c| *c != '-' && !c.is_whitespace())
        .collect();
    if hex_only.len() != 64 {
        return Err(CryptoError::InvalidInput(
            "recovery passkey must encode exactly 256 bits (64 hex chars)".to_string(),
        ));
    }
    let mut key = Zeroizing::new([0u8; 32]);
    for (i, pair) in hex_only.as_bytes().chunks(2).enumerate() {
        let s = std::str::from_utf8(pair)
            .map_err(|_| CryptoError::InvalidInput("non-ASCII recovery passkey".to_string()))?;
        key[i] = u8::from_str_radix(s, 16).map_err(|_| {
            CryptoError::InvalidInput("invalid hex in recovery passkey".to_string())
        })?;
    }
    Ok(key)
}

/// Wraps `master_key` under the 256-bit `recovery_passkey` using XChaCha20-Poly1305.
pub fn wrap_master_key_with_passkey(
    master_key: &MasterKey,
    recovery_passkey: &str,
) -> Result<RecoveryPasskeyWrap, CryptoError> {
    let kek = parse_recovery_passkey(recovery_passkey)?;
    let mut nonce = [0u8; 24];
    getrandom::getrandom(&mut nonce).map_err(|e| CryptoError::Rng(e.to_string()))?;

    let cipher = XChaCha20Poly1305::new(kek.as_slice().into());
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: master_key.as_bytes(),
                aad: RECOVERY_WRAP_AAD,
            },
        )
        .map_err(|e| CryptoError::Encryption(e.to_string()))?;

    Ok(RecoveryPasskeyWrap { nonce, ciphertext })
}

/// Unwraps a persisted [`RecoveryPasskeyWrap`] using `recovery_passkey`, returning the Vault [`MasterKey`].
pub fn unwrap_master_key_with_passkey(
    wrap: &RecoveryPasskeyWrap,
    recovery_passkey: &str,
) -> Result<MasterKey, CryptoError> {
    let kek = parse_recovery_passkey(recovery_passkey)?;
    let cipher = XChaCha20Poly1305::new(kek.as_slice().into());
    let plaintext = Zeroizing::new(
        cipher
            .decrypt(
                XNonce::from_slice(&wrap.nonce),
                Payload {
                    msg: &wrap.ciphertext,
                    aad: RECOVERY_WRAP_AAD,
                },
            )
            .map_err(|_| CryptoError::DecryptionFailed)?,
    );
    if plaintext.len() != 32 {
        return Err(CryptoError::DecryptionFailed);
    }
    let mut key_bytes = [0u8; 32];
    key_bytes.copy_from_slice(&plaintext);
    Ok(MasterKey::from_bytes(key_bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_passkey_wraps_and_unwraps_master_key_cleanly() {
        let mk = MasterKey::from_bytes([0x42; 32]);
        let pk = generate_recovery_passkey().expect("generate passkey");
        assert!(is_recovery_passkey(&pk));

        let wrap = wrap_master_key_with_passkey(&mk, &pk).expect("wrap master key");
        // Verify case-insensitive + whitespace tolerance
        let messy = format!("  {}  ", pk.to_ascii_lowercase());
        let unwrapped = unwrap_master_key_with_passkey(&wrap, &messy).expect("unwrap");
        assert_eq!(unwrapped.as_bytes(), mk.as_bytes());
    }

    #[test]
    fn wrong_recovery_passkey_fails_aead_authentication() {
        let mk = MasterKey::from_bytes([0x99; 32]);
        let pk1 = generate_recovery_passkey().unwrap();
        let pk2 = generate_recovery_passkey().unwrap();
        assert_ne!(&*pk1, &*pk2);

        let wrap = wrap_master_key_with_passkey(&mk, &pk1).unwrap();
        assert!(unwrap_master_key_with_passkey(&wrap, &pk2).is_err());
    }
}
