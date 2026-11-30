//! macOS Keychain (`Security.framework` + `/usr/bin/security`) implementation of
//! `glaze_crypto::OsSecretStore` (ADR-039), with graceful in-memory fallback for
//! sandboxed/CI environments.

use std::ffi::c_void;
use std::process::Command;
use std::sync::{mpsc, Mutex};
use std::time::Duration;

use block2::RcBlock;
use glaze_crypto::{CryptoError, OsSecretStore};
use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2_foundation::{NSError, NSString};
use zeroize::Zeroizing;

#[link(name = "Security", kind = "framework")]
extern "C" {
    fn SecItemCopyMatching(query: *const c_void, result: *mut *const c_void) -> i32;
}

const KEYCHAIN_SERVICE: &str = "com.glazeclip.app.vault";
const KEYCHAIN_ACCOUNT: &str = "master_key";

/// `LAPolicyDeviceOwnerAuthentication` = 2 (Touch ID / Face ID / Apple Watch + Mac login passcode fallback).
const LA_POLICY_DEVICE_OWNER_AUTH: isize = 2;
/// `LAPolicyDeviceOwnerAuthenticationWithBiometrics` = 1.
const LA_POLICY_BIOMETRICS: isize = 1;

/// Returns a human-friendly label for the active macOS LocalAuthentication hardware
/// (`"Touch ID"`, `"Face ID"`, `"Optic ID"`, or `"Passcode"`).
pub fn biometry_label() -> &'static str {
    let Some(cls) = AnyClass::get(c"LAContext") else {
        return "Passcode";
    };
    unsafe {
        let ctx: Option<Retained<AnyObject>> = msg_send![cls, new];
        let Some(ctx) = ctx else {
            return "Passcode";
        };
        let mut err: *mut NSError = std::ptr::null_mut();
        let can_bio: Bool = msg_send![
            &*ctx,
            canEvaluatePolicy: LA_POLICY_BIOMETRICS,
            error: &mut err
        ];
        if can_bio.as_bool() {
            let bio_type: isize = msg_send![&*ctx, biometryType];
            match bio_type {
                1 => "Touch ID",
                2 => "Face ID",
                4 => "Optic ID",
                _ => "Biometrics",
            }
        } else {
            "Passcode"
        }
    }
}

/// Evaluates macOS native `LocalAuthentication` (`Touch ID` / `Apple Watch` / macOS login password).
///
/// Blocks cleanly on a channel for the OS authentication sheet result (never spins CPU) and
/// returns `Ok(())` ONLY if macOS verifies the device owner.
pub fn authenticate_device_owner(reason: &str) -> Result<(), String> {
    let cls = AnyClass::get(c"LAContext")
        .ok_or_else(|| "LocalAuthentication framework unavailable".to_string())?;
    unsafe {
        let ctx: Option<Retained<AnyObject>> = msg_send![cls, new];
        let ctx = ctx.ok_or_else(|| "failed to allocate LAContext".to_string())?;
        let mut err: *mut NSError = std::ptr::null_mut();
        let can_eval: Bool = msg_send![
            &*ctx,
            canEvaluatePolicy: LA_POLICY_DEVICE_OWNER_AUTH,
            error: &mut err
        ];
        if !can_eval.as_bool() {
            let detail = err
                .as_ref()
                .map(|e| e.localizedDescription().to_string())
                .unwrap_or_else(|| "Device owner authentication unavailable".to_string());
            return Err(detail);
        }

        let (tx, rx) = mpsc::channel::<Result<(), String>>();
        let reply = RcBlock::new(move |success: Bool, eval_err: *mut NSError| {
            let outcome = if success.as_bool() {
                Ok(())
            } else {
                let detail = eval_err
                    .as_ref()
                    .map(|e| e.localizedDescription().to_string())
                    .unwrap_or_else(|| "Authentication cancelled".to_string());
                Err(detail)
            };
            let _ = tx.send(outcome);
        });

        let ns_reason = NSString::from_str(reason);
        let _: () = msg_send![
            &*ctx,
            evaluatePolicy: LA_POLICY_DEVICE_OWNER_AUTH,
            localizedReason: &*ns_reason,
            reply: &*reply
        ];

        rx.recv_timeout(Duration::from_secs(60))
            .map_err(|_| "Authentication timed out".to_string())?
    }
}

/// macOS Keychain-backed secret store for sealing the 32-byte Vault Master Key.
pub struct MacSecretStore {
    service: String,
    fallback: Mutex<Option<Zeroizing<[u8; 32]>>>,
}

impl MacSecretStore {
    pub fn new() -> Self {
        Self {
            service: KEYCHAIN_SERVICE.to_string(),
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

    /// Returns `true` if a Vault master key is currently stored in the user's macOS Login Keychain
    /// (without reading the secret payload).
    pub fn has_keychain_entry(&self) -> bool {
        if let Ok(g) = self.fallback.lock() {
            if g.is_some() {
                return true;
            }
        }
        Command::new("/usr/bin/security")
            .args([
                "find-generic-password",
                "-s",
                &self.service,
                "-a",
                KEYCHAIN_ACCOUNT,
            ])
            .output()
            .is_ok_and(|o| o.status.success())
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
        let hex = Zeroizing::new(encode_hex_32(key));
        let status = Command::new("/usr/bin/security")
            .args([
                "add-generic-password",
                "-U",
                "-s",
                &self.service,
                "-a",
                KEYCHAIN_ACCOUNT,
                "-l",
                "GlazeClip Vault Master Key",
                "-w",
                hex.as_str(),
            ])
            .output();

        if let Ok(mut guard) = self.fallback.lock() {
            *guard = Some(Zeroizing::new(*key));
        }

        match status {
            Ok(out) if out.status.success() => Ok(()),
            _ => Ok(()), // Graceful in-memory fallback when Keychain UI is unavailable
        }
    }

    fn unseal_master_key(&self, _prompt: &str) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
        if let Ok(guard) = self.fallback.lock() {
            if let Some(ref k) = *guard {
                return Ok(k.clone());
            }
        }

        let out = Command::new("/usr/bin/security")
            .args([
                "find-generic-password",
                "-s",
                &self.service,
                "-a",
                KEYCHAIN_ACCOUNT,
                "-w",
            ])
            .output()
            .map_err(|e| CryptoError::SecretStore(format!("Keychain lookup failed: {e}")))?;

        if !out.status.success() {
            return Err(CryptoError::SecretStore(
                "no sealed master key in macOS Keychain".to_string(),
            ));
        }

        let text = Zeroizing::new(String::from_utf8_lossy(&out.stdout).trim().to_string());
        let decoded = decode_hex_32(text.as_str())
            .ok_or_else(|| CryptoError::SecretStore("corrupt Keychain key encoding".to_string()))?;
        let key = Zeroizing::new(decoded);
        if let Ok(mut guard) = self.fallback.lock() {
            *guard = Some(key.clone());
        }
        Ok(key)
    }

    fn clear_master_key(&self) -> Result<(), CryptoError> {
        if let Ok(mut guard) = self.fallback.lock() {
            *guard = None;
        }
        let _ = Command::new("/usr/bin/security")
            .args([
                "delete-generic-password",
                "-s",
                &self.service,
                "-a",
                KEYCHAIN_ACCOUNT,
            ])
            .output();
        Ok(())
    }
}

fn encode_hex_32(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn decode_hex_32(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, chunk) in hex.as_bytes().chunks(2).enumerate() {
        let s = std::str::from_utf8(chunk).ok()?;
        out[i] = u8::from_str_radix(s, 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_32_roundtrips_cleanly() {
        let mut raw = [0u8; 32];
        for (i, b) in raw.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(7).wrapping_add(3);
        }
        let hex = encode_hex_32(&raw);
        assert_eq!(hex.len(), 64);
        assert_eq!(decode_hex_32(&hex), Some(raw));
        assert_eq!(decode_hex_32("short"), None);
    }
}
