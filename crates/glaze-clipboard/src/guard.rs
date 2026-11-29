//! Cross-platform clipboard recording guards, privacy filters, and Vault auto-clear policy.

use std::time::{Duration, Instant};

use glaze_core::model::{PrivacyMarkers, RawClipboardPayload};

/// Default suppression window after GlazeClip writes to the OS clipboard itself.
pub const DEFAULT_SELF_RECORD_SUPPRESS: Duration = Duration::from_secs(2);

/// Default countdown before clearing a Vault secret from the OS clipboard.
pub const DEFAULT_VAULT_CLEAR_DURATION: Duration = Duration::from_secs(20);

/// Default password managers and sensitive applications excluded from clipboard recording.
pub const DEFAULT_EXCLUDED_APPS: &[&str] = &[
    "com.1password.1password",
    "com.agilebits.onepassword7",
    "com.bitwarden.desktop",
    "org.keepassxc.keepassxc",
    "com.apple.keychainaccess",
    "com.dashlane.dashlanephonefinal",
    "1Password.exe",
    "Bitwarden.exe",
    "KeePassXC.exe",
    "KeePass.exe",
];

/// Prevents infinite copy/paste loops when GlazeClip writes back to the OS clipboard.
#[derive(Debug, Clone, Default)]
pub struct SelfRecordGuard {
    /// Suppress recording until this timestamp.
    pub suppress_until: Option<Instant>,
    /// Skip the very next clipboard change event regardless of timing.
    pub skip_next_change: bool,
    /// Content hash of the last payload written by GlazeClip itself.
    pub last_written_hash: Option<String>,
}

impl SelfRecordGuard {
    /// Creates a new inactive guard.
    pub fn new() -> Self {
        Self::default()
    }

    /// Suppresses recording for `duration` starting from `Instant::now()`.
    pub fn suppress_for(&mut self, duration: Duration) {
        self.suppress_for_at(Instant::now(), duration);
    }

    /// Suppresses recording for `duration` starting from `now`.
    pub fn suppress_for_at(&mut self, now: Instant, duration: Duration) {
        self.suppress_until = Some(now + duration);
    }

    /// Marks a self-initiated clipboard write with the default 2-second suppression window,
    /// `skip_next_change = true`, and optional content hash.
    pub fn mark_self_write(&mut self, content_hash: Option<String>) {
        self.mark_self_write_at(Instant::now(), DEFAULT_SELF_RECORD_SUPPRESS, content_hash);
    }

    /// Deterministic version of [`Self::mark_self_write`] for testing.
    pub fn mark_self_write_at(
        &mut self,
        now: Instant,
        duration: Duration,
        content_hash: Option<String>,
    ) {
        self.suppress_until = Some(now + duration);
        self.skip_next_change = true;
        self.last_written_hash = content_hash;
    }

    /// Returns `true` if the observed clipboard change should be ignored as a self-write.
    ///
    /// Consumes `skip_next_change` when triggered.
    pub fn should_ignore(&mut self, now: Instant, content_hash: Option<&str>) -> bool {
        if self.skip_next_change {
            self.skip_next_change = false;
            return true;
        }

        if let Some(until) = self.suppress_until {
            if now < until {
                return true;
            }
            self.suppress_until = None;
        }

        if let (Some(last), Some(current)) = (self.last_written_hash.as_deref(), content_hash) {
            if last == current {
                return true;
            }
        }

        false
    }

    /// Resets all suppression state.
    pub fn clear(&mut self) {
        self.suppress_until = None;
        self.skip_next_change = false;
        self.last_written_hash = None;
    }
}

/// Manages excluded applications (macOS bundle IDs and Windows process names).
#[derive(Debug, Clone)]
pub struct ExcludedApps {
    entries: Vec<String>,
}

impl Default for ExcludedApps {
    fn default() -> Self {
        Self::new()
    }
}

impl ExcludedApps {
    /// Creates an [`ExcludedApps`] list seeded with [`DEFAULT_EXCLUDED_APPS`].
    pub fn new() -> Self {
        Self {
            entries: DEFAULT_EXCLUDED_APPS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        }
    }

    /// Adds a custom bundle ID or process name (case-insensitive deduplication).
    pub fn add(&mut self, entry: impl Into<String>) {
        let entry = entry.into();
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            return;
        }
        if !self
            .entries
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(trimmed))
        {
            self.entries.push(trimmed.to_string());
        }
    }

    /// Removes an excluded entry (case-insensitive). Returns `true` if removed.
    pub fn remove(&mut self, entry: &str) -> bool {
        let before = self.entries.len();
        self.entries
            .retain(|existing| !existing.eq_ignore_ascii_case(entry));
        self.entries.len() != before
    }

    /// Returns all configured excluded entries.
    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    /// Returns `true` if either `app_name` or `bundle_id` matches any excluded entry
    /// (case-insensitive).
    pub fn is_excluded(&self, app_name: Option<&str>, bundle_id: Option<&str>) -> bool {
        let matches = |candidate: &str| {
            self.entries
                .iter()
                .any(|entry| entry.eq_ignore_ascii_case(candidate))
        };

        if let Some(bundle) = bundle_id {
            if matches(bundle) {
                return true;
            }
        }
        if let Some(app) = app_name {
            if matches(app) {
                return true;
            }
        }
        false
    }
}

/// Returns `true` if the OS privacy markers require dropping the payload.
///
/// Drops any payload carrying:
/// - macOS: `org.nspasteboard.ConcealedType`, `org.nspasteboard.TransientType`,
///   `org.nspasteboard.AutoGeneratedType`
/// - Windows: `ExcludeClipboardContentFromMonitorProcessing`,
///   `CanIncludeInClipboardHistory == 0`
pub const fn is_privacy_filtered(markers: PrivacyMarkers) -> bool {
    markers.concealed || markers.transient || markers.auto_generated || markers.exclude_from_cloud
}

/// Conditional auto-clear countdown for secrets copied from the Vault.
#[derive(Debug, Clone, Default)]
pub struct VaultAutoClear {
    pending: Option<PendingVaultClear>,
}

#[derive(Debug, Clone)]
struct PendingVaultClear {
    secret_hash: String,
    clear_at: Instant,
}

impl VaultAutoClear {
    /// Creates an empty [`VaultAutoClear`] tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Schedules a conditional clipboard clear after [`DEFAULT_VAULT_CLEAR_DURATION`] (20s).
    pub fn schedule(&mut self, secret_hash: impl Into<String>) {
        self.schedule_at(secret_hash, Instant::now(), DEFAULT_VAULT_CLEAR_DURATION);
    }

    /// Schedules a conditional clipboard clear at `now + duration`.
    pub fn schedule_at(
        &mut self,
        secret_hash: impl Into<String>,
        now: Instant,
        duration: Duration,
    ) {
        self.pending = Some(PendingVaultClear {
            secret_hash: secret_hash.into(),
            clear_at: now + duration,
        });
    }

    /// Returns remaining whole seconds (rounded up) until auto-clear, or `None` if inactive.
    pub fn remaining_secs(&self, now: Instant) -> Option<u64> {
        let pending = self.pending.as_ref()?;
        if now >= pending.clear_at {
            Some(0)
        } else {
            let rem = pending.clear_at.duration_since(now);
            let secs = rem.as_secs() + u64::from(rem.subsec_nanos() > 0);
            Some(secs)
        }
    }

    /// Returns `true` ONLY if `now >= clear_at` AND `current_clipboard_hash` matches the
    /// scheduled `secret_hash`. Never wipes newer content the user copied afterwards.
    pub fn should_clear(&self, now: Instant, current_clipboard_hash: Option<&str>) -> bool {
        let Some(pending) = self.pending.as_ref() else {
            return false;
        };
        if now < pending.clear_at {
            return false;
        }
        current_clipboard_hash == Some(pending.secret_hash.as_str())
    }

    /// Returns `true` if a Vault auto-clear countdown is currently armed.
    pub fn is_active(&self) -> bool {
        self.pending.is_some()
    }

    /// Cancels or clears the pending auto-clear entry.
    pub fn cancel(&mut self) {
        self.pending = None;
    }
}

/// Reason a clipboard capture was dropped by [`ClipboardPolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropReason {
    Paused,
    SelfRecord,
    PrivacyMarker,
    ExcludedApp,
}

/// Combined cross-platform clipboard recording policy.
#[derive(Debug, Clone, Default)]
pub struct ClipboardPolicy {
    pub self_record: SelfRecordGuard,
    pub excluded_apps: ExcludedApps,
    pub paused: bool,
    pub vault_auto_clear: VaultAutoClear,
}

impl ClipboardPolicy {
    /// Creates a new policy with default excluded apps and recording enabled.
    pub fn new() -> Self {
        Self {
            self_record: SelfRecordGuard::new(),
            excluded_apps: ExcludedApps::new(),
            paused: false,
            vault_auto_clear: VaultAutoClear::new(),
        }
    }

    /// Evaluates whether `payload` should be recorded or dropped.
    pub fn evaluate(
        &mut self,
        payload: &RawClipboardPayload,
        content_hash: Option<&str>,
        now: Instant,
    ) -> Result<(), DropReason> {
        if self.paused {
            return Err(DropReason::Paused);
        }
        if self.self_record.should_ignore(now, content_hash) {
            return Err(DropReason::SelfRecord);
        }
        if is_privacy_filtered(payload.privacy) {
            return Err(DropReason::PrivacyMarker);
        }
        if self.excluded_apps.is_excluded(
            payload.source_app.as_deref(),
            payload.source_bundle_id.as_deref(),
        ) {
            return Err(DropReason::ExcludedApp);
        }
        Ok(())
    }
}
