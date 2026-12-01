//! Signed auto-updater (Oyenza Signed Envelope, ADR-004), scheduler, and platform staging helpers.

pub mod envelope;
pub mod error;
pub mod platform;
pub mod scheduler;
pub mod transport;

pub use envelope::{
    verify_manifest, verify_manifest_status, DownloadAsset, ManifestCheckResult, PublicKeyRing,
    ReleasePayload, SemVer, SignedEnvelope, DEFAULT_MANIFEST_URL, EMBEDDED_UPDATE_KEYS,
};
pub use error::UpdateError;
pub use platform::{
    macos_attach_dmg_cmd, macos_codesign_verify_cmd, macos_ditto_copy_cmd, macos_swap_plan,
    windows_silent_install_cmd, CommandSpec, MacOsSwapPlan,
};
pub use scheduler::{
    sha256_hex, UpdateMemory, UpdateScheduler, CHECK_EVERY_S, DOWNLOAD_TIMEOUT, FIRST_CHECK_S,
    MANIFEST_TIMEOUT, MAX_MANIFEST_BYTES,
};
pub use transport::HttpTransport;

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::Path;
    use std::time::Duration;

    use base64::engine::general_purpose::STANDARD as BASE64_STD;
    use base64::Engine as _;
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;

    struct MockTransport {
        responses: HashMap<String, (u16, Vec<u8>)>,
    }

    impl HttpTransport for MockTransport {
        fn get_bytes(
            &self,
            url: &str,
            _timeout: Duration,
            max_bytes: usize,
        ) -> Result<(u16, Vec<u8>), String> {
            let (status, body) = self
                .responses
                .get(url)
                .ok_or_else(|| format!("mock 404 for {url}"))?;
            if body.len() > max_bytes {
                return Err(format!("response exceeds max_bytes ({max_bytes})"));
            }
            Ok((*status, body.clone()))
        }
    }

    fn make_signed_envelope(signing_key: &SigningKey, key_id: &str, payload_json: &str) -> String {
        let sig = signing_key.sign(payload_json.as_bytes());
        let env = SignedEnvelope {
            payload: payload_json.to_string(),
            signature: BASE64_STD.encode(sig.to_bytes()),
            key: key_id.to_string(),
        };
        serde_json::to_string(&env).unwrap()
    }

    fn sample_payload_json(version: &str, url: &str, size: u64, sha256: &str) -> String {
        let payload = ReleasePayload {
            schema: 1,
            version: version.to_string(),
            headline: "Faster sync & polish".to_string(),
            notes_url: "https://glazeclip.app/releases/0.2.0".to_string(),
            mac: Some(DownloadAsset {
                url: url.to_string(),
                size,
                sha256: sha256.to_string(),
            }),
            windows: Some(DownloadAsset {
                url: "https://glazeclip.app/downloads/GlazeClip-0.2.0-setup.exe".to_string(),
                size: 12_345,
                sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    .to_string(),
            }),
        };
        serde_json::to_string(&payload).unwrap()
    }

    #[test]
    fn embedded_update_keys_loads_two_valid_keys() {
        let ring = PublicKeyRing::load_embedded().unwrap();
        assert_eq!(ring.len(), 2);
        assert!(ring.get("919500a2954b3cb8").is_some());
        assert!(ring.get("0c5034b00118d7ac").is_some());
    }

    #[test]
    fn verify_manifest_status_distinguishes_up_to_date_and_notes_alias() {
        let sk = SigningKey::from_bytes(&[9u8; 32]);
        let mut ring = PublicKeyRing::new();
        ring.insert("1122334455667788".to_string(), sk.verifying_key());

        let legacy_notes_payload = r#"{"headline":"GlazeClip v0.4.10","notes":"https://github.com/adityahimaone/glazeclip/releases/tag/v0.4.10","schema":1,"version":"0.4.10","mac":null,"windows":null}"#;
        let raw = make_signed_envelope(&sk, "1122334455667788", legacy_notes_payload);

        let same = verify_manifest_status(&raw, &ring, "0.4.10").unwrap();
        assert_eq!(
            same,
            ManifestCheckResult::UpToDate {
                current: "0.4.10".to_string(),
                latest: "0.4.10".to_string()
            }
        );

        let newer = verify_manifest_status(&raw, &ring, "0.4.9").unwrap();
        assert!(matches!(
            newer,
            ManifestCheckResult::UpdateAvailable(ref p)
                if p.version == "0.4.10"
                && p.notes_url == "https://github.com/adityahimaone/glazeclip/releases/tag/v0.4.10"
        ));
    }

    #[test]
    fn valid_ed25519_manifest_passes() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let mut ring = PublicKeyRing::new();
        ring.insert("1122334455667788".to_string(), sk.verifying_key());

        let payload = sample_payload_json(
            "0.2.0",
            "https://glazeclip.app/downloads/GlazeClip-0.2.0.dmg",
            42,
            &sha256_hex(b"dmg-bytes"),
        );
        let raw = make_signed_envelope(&sk, "1122334455667788", &payload);

        let verified = verify_manifest(&raw, &ring, "0.1.0").unwrap();
        assert_eq!(verified.version, "0.2.0");
        assert_eq!(verified.schema, 1);
    }

    #[test]
    fn tampered_payload_fails() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let mut ring = PublicKeyRing::new();
        ring.insert("1122334455667788".to_string(), sk.verifying_key());

        let payload = sample_payload_json(
            "0.2.0",
            "https://glazeclip.app/downloads/GlazeClip-0.2.0.dmg",
            42,
            &sha256_hex(b"dmg-bytes"),
        );
        let mut env: SignedEnvelope =
            serde_json::from_str(&make_signed_envelope(&sk, "1122334455667788", &payload)).unwrap();
        env.payload = env.payload.replace("0.2.0", "0.9.9");
        let tampered = serde_json::to_string(&env).unwrap();

        let err = verify_manifest(&tampered, &ring, "0.1.0").unwrap_err();
        assert!(matches!(err, UpdateError::InvalidSignature));
    }

    #[test]
    fn tampered_signature_fails() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let mut ring = PublicKeyRing::new();
        ring.insert("1122334455667788".to_string(), sk.verifying_key());

        let payload = sample_payload_json(
            "0.2.0",
            "https://glazeclip.app/downloads/GlazeClip-0.2.0.dmg",
            42,
            &sha256_hex(b"dmg-bytes"),
        );
        let mut env: SignedEnvelope =
            serde_json::from_str(&make_signed_envelope(&sk, "1122334455667788", &payload)).unwrap();
        let mut sig_bytes = BASE64_STD.decode(&env.signature).unwrap();
        sig_bytes[0] ^= 0xFF;
        env.signature = BASE64_STD.encode(sig_bytes);
        let tampered = serde_json::to_string(&env).unwrap();

        let err = verify_manifest(&tampered, &ring, "0.1.0").unwrap_err();
        assert!(matches!(err, UpdateError::InvalidSignature));
    }

    #[test]
    fn unknown_key_id_fails() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let ring = PublicKeyRing::load_embedded().unwrap();

        let payload = sample_payload_json(
            "0.2.0",
            "https://glazeclip.app/downloads/GlazeClip-0.2.0.dmg",
            42,
            &sha256_hex(b"dmg-bytes"),
        );
        let raw = make_signed_envelope(&sk, "deadbeefcafebabe", &payload);

        let err = verify_manifest(&raw, &ring, "0.1.0").unwrap_err();
        assert!(matches!(err, UpdateError::UnknownKeyId(_)));
    }

    #[test]
    fn downgrade_version_fails() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let mut ring = PublicKeyRing::new();
        ring.insert("1122334455667788".to_string(), sk.verifying_key());

        let payload = sample_payload_json(
            "0.1.0",
            "https://glazeclip.app/downloads/GlazeClip-0.1.0.dmg",
            42,
            &sha256_hex(b"dmg-bytes"),
        );
        let raw = make_signed_envelope(&sk, "1122334455667788", &payload);

        let err = verify_manifest(&raw, &ring, "0.2.0").unwrap_err();
        assert!(matches!(err, UpdateError::DowngradeRejected { .. }));
    }

    #[test]
    fn non_https_url_fails() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let mut ring = PublicKeyRing::new();
        ring.insert("1122334455667788".to_string(), sk.verifying_key());

        let payload = sample_payload_json(
            "0.2.0",
            "http://glazeclip.app/downloads/GlazeClip-0.2.0.dmg",
            42,
            &sha256_hex(b"dmg-bytes"),
        );
        let raw = make_signed_envelope(&sk, "1122334455667788", &payload);

        let err = verify_manifest(&raw, &ring, "0.1.0").unwrap_err();
        assert!(matches!(err, UpdateError::InsecureUrl(_)));
    }

    #[test]
    fn scheduler_download_sha256_mismatch_and_install_on_start_clear() {
        let tmp_dir =
            std::env::temp_dir().join(format!("glaze-updater-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let mem_path = tmp_dir.join("update.json");

        let mut scheduler = UpdateScheduler::open(mem_path.clone()).unwrap();
        assert!(!scheduler.should_check_now(100, 0));
        assert!(scheduler.should_check_now(FIRST_CHECK_S, 0));

        let good_bytes = b"valid-installer-binary".to_vec();
        let good_sha = sha256_hex(&good_bytes);
        let url = "https://glazeclip.app/downloads/GlazeClip-0.2.0.dmg".to_string();

        let mut responses = HashMap::new();
        responses.insert(url.clone(), (200, good_bytes.clone()));
        let transport = MockTransport { responses };

        // 1. SHA-256 mismatch must fail and remove .part
        let bad_asset = DownloadAsset {
            url: url.clone(),
            size: good_bytes.len() as u64,
            sha256: "0000000000000000000000000000000000000000000000000000000000000000".to_string(),
        };
        let err = scheduler
            .download_and_verify(&transport, &bad_asset, &tmp_dir, "update.dmg")
            .unwrap_err();
        assert!(matches!(err, UpdateError::Sha256Mismatch { .. }));
        assert!(!tmp_dir.join("update.dmg.part").exists());

        // 2. Valid download renames .part -> final and sets install_on_start
        let good_asset = DownloadAsset {
            url,
            size: good_bytes.len() as u64,
            sha256: good_sha,
        };
        let staged = scheduler
            .download_and_verify(&transport, &good_asset, &tmp_dir, "update.dmg")
            .unwrap();
        assert!(staged.exists());
        assert!(scheduler.memory().install_on_start);

        // 3. take_install_on_start clears flag on disk BEFORE returning staged path
        let taken = scheduler.take_install_on_start().unwrap();
        assert_eq!(taken, Some(staged));
        assert!(!scheduler.memory().install_on_start);
        let reloaded = UpdateMemory::load(&mem_path).unwrap();
        assert!(!reloaded.install_on_start);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn platform_staging_command_builders() {
        let dmg = Path::new("/tmp/GlazeClip.dmg");
        let attach = macos_attach_dmg_cmd(dmg);
        assert_eq!(attach.program, "/usr/bin/hdiutil");
        assert_eq!(
            attach.args,
            vec!["attach", "-nobrowse", "-readonly", "/tmp/GlazeClip.dmg"]
        );

        let verify = macos_codesign_verify_cmd(Path::new("/tmp/GlazeClip.app"));
        assert_eq!(verify.program, "/usr/bin/codesign");
        assert_eq!(
            verify.args,
            vec!["--verify", "--deep", "--strict", "/tmp/GlazeClip.app"]
        );

        let win = windows_silent_install_cmd(Path::new("C:\\Temp\\GlazeClip-setup.exe"));
        assert_eq!(win.args, vec!["/S", "/reopen"]);
    }
}
