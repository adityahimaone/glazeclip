//! Update check scheduler, atomic `update.json` memory, and `.part` verified downloads.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::envelope::{
    verify_manifest, verify_manifest_status, DownloadAsset, ManifestCheckResult, PublicKeyRing,
    ReleasePayload,
};
use crate::error::UpdateError;
use crate::transport::HttpTransport;

/// Delay before the first automatic update check after app launch (120 seconds).
pub const FIRST_CHECK_S: u64 = 120;

/// Interval between automatic update checks (3600 seconds / 1 hour).
pub const CHECK_EVERY_S: u64 = 3600;

/// Default maximum manifest response size (256 KiB).
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;

/// Default HTTP timeout for manifest fetches.
pub const MANIFEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Default HTTP timeout for artifact downloads.
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);

/// Persisted updater state stored atomically in `update.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateMemory {
    pub last_check_epoch_s: Option<u64>,
    pub available_version: Option<String>,
    pub staged_path: Option<PathBuf>,
    pub install_on_start: bool,
}

impl UpdateMemory {
    /// Loads `update.json` if present, or returns `Default::default()` if missing.
    pub fn load(path: &Path) -> Result<Self, UpdateError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)?;
        serde_json::from_str(&raw)
            .map_err(|e| UpdateError::InvalidPayload(format!("update.json parse failed: {e}")))
    }

    /// Atomically writes `update.json` via a sibling `.tmp` file + rename.
    pub fn save_atomic(&self, path: &Path) -> Result<(), UpdateError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp_path = path.with_extension("json.tmp");
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| UpdateError::InvalidPayload(format!("serialize update.json: {e}")))?;
        fs::write(&tmp_path, json)?;
        fs::rename(&tmp_path, path)?;
        Ok(())
    }
}

/// Computes lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Coordinates periodic update checks, manual `Check Now`, verified `.part` downloads, and `install_on_start`.
pub struct UpdateScheduler {
    memory_path: PathBuf,
    memory: UpdateMemory,
}

impl UpdateScheduler {
    /// Creates a scheduler backed by `memory_path` (typically `<app_data>/update.json`).
    pub fn open(memory_path: PathBuf) -> Result<Self, UpdateError> {
        let memory = UpdateMemory::load(&memory_path)?;
        Ok(Self {
            memory_path,
            memory,
        })
    }

    /// Returns a read-only view of the persisted updater memory.
    pub fn memory(&self) -> &UpdateMemory {
        &self.memory
    }

    /// Returns `true` if an automatic check is due given `now_epoch_s` and `app_started_epoch_s`.
    pub fn should_check_now(&self, now_epoch_s: u64, app_started_epoch_s: u64) -> bool {
        if now_epoch_s < app_started_epoch_s.saturating_add(FIRST_CHECK_S) {
            return false;
        }
        match self.memory.last_check_epoch_s {
            None => true,
            Some(last) => now_epoch_s >= last.saturating_add(CHECK_EVERY_S),
        }
    }

    /// Performs an immediate update check ("Check Now"), verifies the signed manifest,
    /// distinguishes [`ManifestCheckResult::UpToDate`] from [`ManifestCheckResult::UpdateAvailable`],
    /// and atomically persists `last_check_epoch_s` and `available_version`.
    pub fn check_status_now(
        &mut self,
        transport: &dyn HttpTransport,
        manifest_url: &str,
        keys: &PublicKeyRing,
        current_version: &str,
        now_epoch_s: u64,
    ) -> Result<ManifestCheckResult, UpdateError> {
        if !manifest_url.starts_with("https://") {
            return Err(UpdateError::InsecureUrl(manifest_url.to_string()));
        }

        let (status, bytes) = transport
            .get_bytes(manifest_url, MANIFEST_TIMEOUT, MAX_MANIFEST_BYTES)
            .map_err(UpdateError::Http)?;
        if !(200..300).contains(&status) {
            return Err(UpdateError::Http(format!(
                "unexpected HTTP status {status}"
            )));
        }

        let raw_json = String::from_utf8(bytes)
            .map_err(|e| UpdateError::InvalidEnvelope(format!("manifest is not UTF-8: {e}")))?;

        let result = verify_manifest_status(&raw_json, keys, current_version)?;
        self.memory.last_check_epoch_s = Some(now_epoch_s);
        self.memory.available_version = match &result {
            ManifestCheckResult::UpdateAvailable(payload) => Some(payload.version.clone()),
            ManifestCheckResult::UpToDate { .. } => None,
        };
        self.memory.save_atomic(&self.memory_path)?;
        Ok(result)
    }

    /// Performs an immediate update check ("Check Now"), verifies the signed manifest,
    /// and atomically persists `last_check_epoch_s` and `available_version`.
    pub fn check_now(
        &mut self,
        transport: &dyn HttpTransport,
        manifest_url: &str,
        keys: &PublicKeyRing,
        current_version: &str,
        now_epoch_s: u64,
    ) -> Result<ReleasePayload, UpdateError> {
        if !manifest_url.starts_with("https://") {
            return Err(UpdateError::InsecureUrl(manifest_url.to_string()));
        }

        let (status, bytes) = transport
            .get_bytes(manifest_url, MANIFEST_TIMEOUT, MAX_MANIFEST_BYTES)
            .map_err(UpdateError::Http)?;
        if !(200..300).contains(&status) {
            return Err(UpdateError::Http(format!(
                "unexpected HTTP status {status}"
            )));
        }

        let raw_json = String::from_utf8(bytes)
            .map_err(|e| UpdateError::InvalidEnvelope(format!("manifest is not UTF-8: {e}")))?;

        let payload = verify_manifest(&raw_json, keys, current_version)?;
        self.memory.last_check_epoch_s = Some(now_epoch_s);
        self.memory.available_version = Some(payload.version.clone());
        self.memory.save_atomic(&self.memory_path)?;
        Ok(payload)
    }

    /// Downloads `asset` into `<dest_dir>/<filename>.part`, verifies exact `size` and `sha256`,
    /// then atomically renames `.part` to `<dest_dir>/<filename>`.
    ///
    /// On size or SHA-256 mismatch, deletes `.part` and returns an error.
    pub fn download_and_verify(
        &mut self,
        transport: &dyn HttpTransport,
        asset: &DownloadAsset,
        dest_dir: &Path,
        filename: &str,
    ) -> Result<PathBuf, UpdateError> {
        if !asset.url.starts_with("https://") {
            return Err(UpdateError::InsecureUrl(asset.url.clone()));
        }

        fs::create_dir_all(dest_dir)?;
        let final_path = dest_dir.join(filename);
        let part_path = dest_dir.join(format!("{filename}.part"));

        let max_bytes = usize::try_from(asset.size)
            .map_err(|_| UpdateError::SizeMismatch {
                expected: asset.size,
                actual: 0,
            })?
            .saturating_add(1);

        let (status, bytes) = transport
            .get_bytes(&asset.url, DOWNLOAD_TIMEOUT, max_bytes)
            .map_err(UpdateError::Http)?;
        if !(200..300).contains(&status) {
            return Err(UpdateError::Http(format!(
                "unexpected HTTP status {status}"
            )));
        }

        fs::write(&part_path, &bytes)?;

        let actual_size = bytes.len() as u64;
        if actual_size != asset.size {
            let _ = fs::remove_file(&part_path);
            return Err(UpdateError::SizeMismatch {
                expected: asset.size,
                actual: actual_size,
            });
        }

        let actual_sha = sha256_hex(&bytes);
        if actual_sha != asset.sha256.to_ascii_lowercase() {
            let _ = fs::remove_file(&part_path);
            return Err(UpdateError::Sha256Mismatch {
                expected: asset.sha256.clone(),
                actual: actual_sha,
            });
        }

        fs::rename(&part_path, &final_path)?;
        self.memory.staged_path = Some(final_path.clone());
        self.memory.install_on_start = true;
        self.memory.save_atomic(&self.memory_path)?;
        Ok(final_path)
    }

    /// Consumes `install_on_start`: clears the flag and atomically saves `update.json`
    /// BEFORE returning the staged path for execution (preventing crash-install loops).
    pub fn take_install_on_start(&mut self) -> Result<Option<PathBuf>, UpdateError> {
        if !self.memory.install_on_start {
            return Ok(None);
        }
        self.memory.install_on_start = false;
        let staged = self.memory.staged_path.clone();
        self.memory.save_atomic(&self.memory_path)?;
        Ok(staged)
    }
}
