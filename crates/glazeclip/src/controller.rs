//! Shared pure-Rust application controller for GlazeClip (macOS & Windows).

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use glaze_clipboard::{
    ClipboardBackend, ClipboardPolicy, DropReason, VaultAutoClear, DEFAULT_VAULT_CLEAR_DURATION,
};
use glaze_core::classify::classify_payload;
use glaze_core::glass::{accent_for_kind, GlassTokens};
use glaze_core::hash::sha256_hex;
use glaze_core::model::{Clip, ClipFilter, ClipKind, Collection, RawClipboardPayload, Rgba};
use glaze_core::secret_guard::{guard_secret, EphemeralSecret};
use glaze_core::transform::{resolve_plain_text, strip_tracking_url};
use glaze_crypto::{
    create_canary, derive_master_key, generate_salt, verify_canary, Argon2Params, Canary,
    VaultItemKind, VaultItemMeta, VaultItemPayload, VaultSession,
};
use glaze_storage::{
    BlobManager, HistoryStore, StoredClip, StoredCollection, VaultItemRecord, VaultStore,
    DEFAULT_MAX_UNPINNED,
};
use glaze_sync::{DeviceIdentity, PairingOffer};
use glaze_updater::UpdateScheduler;
use zeroize::Zeroizing;

/// Active tab in the GlazeClip panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveTab {
    History,
    Favorites,
    Vault,
    Collection(String),
}

/// Result of ingesting a new clipboard payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestOutcome {
    Stored(String),
    GuardedSecret(String),
    Dropped(DropReason),
    Empty,
}

/// Result of a paste action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteOutcome {
    DirectPasted { clip_id: String, plain_text: bool },
    CopiedOnly { clip_id: String, plain_text: bool },
    NothingSelected,
}

/// Shared UI & domain state controller used by both macOS and Windows frontends.
pub struct AppController {
    pub data_dir: PathBuf,
    pub device_id: String,
    pub history: HistoryStore,
    pub vault: VaultStore,
    pub vault_session: VaultSession,
    pub blobs: BlobManager,
    pub policy: ClipboardPolicy,
    pub vault_auto_clear: VaultAutoClear,
    pub ephemeral_secret: Option<EphemeralSecret>,
    pub device_identity: DeviceIdentity,
    pub active_pairing_offer: Option<PairingOffer>,
    pub updater: UpdateScheduler,

    // UI state
    pub active_tab: ActiveTab,
    pub search_query: String,
    pub filter: ClipFilter,
    pub visible_clips: Vec<StoredClip>,
    pub collections: Vec<StoredCollection>,
    pub vault_items: Vec<VaultItemRecord>,
    pub selected_index: usize,
    pub always_plain_text: bool,
    pub auto_strip_tracking_url: bool,
    pub reduce_transparency: bool,
    pub reduce_motion: bool,
    pub dark_mode_override: Option<bool>,
    pub panel_visible: bool,
    pub quick_look_open: bool,
    pub launch_at_login: bool,
    pub toast_message: Option<String>,
    next_seq: u64,
}

impl AppController {
    /// Opens or initializes GlazeClip stores in `data_dir`.
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Self, String> {
        let data_dir = data_dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| format!("failed to create data dir {}: {e}", data_dir.display()))?;

        let history = HistoryStore::open(data_dir.join("history.db"))
            .map_err(|e| format!("failed to open history.db: {e}"))?;
        let vault = VaultStore::open(data_dir.join("vault.db"))
            .map_err(|e| format!("failed to open vault.db: {e}"))?;
        let blobs = BlobManager::new(data_dir.join("blobs"))
            .map_err(|e| format!("failed to init blob manager: {e}"))?;
        let updater = UpdateScheduler::open(data_dir.join("update.json"))
            .map_err(|e| format!("failed to open update scheduler: {e}"))?;

        let device_id = format!("glaze-{}", std::process::id());
        let device_identity = DeviceIdentity::generate(&device_id)
            .map_err(|e| format!("failed to generate device identity: {e}"))?;

        let mut controller = Self {
            data_dir,
            device_id,
            history,
            vault,
            vault_session: VaultSession::new(),
            blobs,
            policy: ClipboardPolicy::new(),
            vault_auto_clear: VaultAutoClear::new(),
            ephemeral_secret: None,
            device_identity,
            active_pairing_offer: None,
            updater,
            active_tab: ActiveTab::History,
            search_query: String::new(),
            filter: ClipFilter::default(),
            visible_clips: Vec::new(),
            collections: Vec::new(),
            vault_items: Vec::new(),
            selected_index: 0,
            always_plain_text: false,
            auto_strip_tracking_url: false, // Default OFF per ADR-011
            reduce_transparency: false,
            reduce_motion: false,
            dark_mode_override: None,
            panel_visible: false,
            quick_look_open: false,
            launch_at_login: false,
            toast_message: None,
            next_seq: 1,
        };
        controller.refresh_visible_clips()?;
        Ok(controller)
    }

    /// Returns current Unix timestamp in milliseconds.
    pub fn now_ms() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    fn next_id(&mut self, prefix: &str) -> String {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        format!("{prefix}-{}-{seq}", Self::now_ms())
    }

    /// Resolves active GlassTokens based on dark mode & Reduce Transparency.
    pub fn glass_tokens(&self, system_dark: bool) -> GlassTokens {
        let dark = self.dark_mode_override.unwrap_or(system_dark);
        if self.reduce_transparency {
            GlassTokens::dark_smoked()
        } else if dark {
            GlassTokens::dark_liquid()
        } else {
            GlassTokens::light_liquid()
        }
    }

    /// Returns accent RGBA for a clip kind.
    pub fn card_accent(kind: ClipKind) -> Rgba {
        accent_for_kind(kind)
    }

    /// Ingests a raw clipboard payload through ClipboardPolicy -> Secret Guard -> HistoryStore.
    pub fn ingest_clipboard_payload(
        &mut self,
        payload: &RawClipboardPayload,
        now: Instant,
    ) -> Result<IngestOutcome, String> {
        let now_ms = Self::now_ms();

        // Compute content hash for policy & dedup.
        let hash_bytes: Vec<u8> = if let Some(ref img) = payload.image_bytes {
            img.clone()
        } else if !payload.file_paths.is_empty() {
            payload.file_paths.join("\n").into_bytes()
        } else if let Some(ref txt) = payload.plain_text {
            txt.as_bytes().to_vec()
        } else {
            return Ok(IngestOutcome::Empty);
        };
        if hash_bytes.is_empty() {
            return Ok(IngestOutcome::Empty);
        }
        let content_hash = sha256_hex(&hash_bytes);

        // 1. Privacy / Self-Record / Excluded Apps / Paused policy check
        if let Err(reason) = self.policy.evaluate(payload, Some(&content_hash), now) {
            return Ok(IngestOutcome::Dropped(reason));
        }

        // 2. Secret Guard (ADR-006): keep detected secrets ONLY in Zeroizing RAM
        if let Some(ref txt) = payload.plain_text {
            let sec_id = self.next_id("sec");
            if let Some(secret) = guard_secret(sec_id.clone(), txt, now_ms) {
                self.ephemeral_secret = Some(secret);
                return Ok(IngestOutcome::GuardedSecret(sec_id));
            }
        }

        // 3. Classify & optionally auto-strip tracking URL (only if opt-in enabled)
        let mut effective_text = payload.plain_text.clone();
        let classified = classify_payload(payload);
        if classified.kind == ClipKind::Link && self.auto_strip_tracking_url {
            if let Some(ref url) = effective_text {
                if let Some(cleaned) = strip_tracking_url(url) {
                    effective_text = Some(cleaned);
                }
            }
        }

        let clip_id = self.next_id("clip");
        let mut raw_blob_path = None;
        let mut raw_mime = None;
        if let Some(ref img) = payload.image_bytes {
            let path = self
                .blobs
                .write_blob(&content_hash, img)
                .map_err(|e| format!("failed to write image blob: {e}"))?;
            raw_blob_path = Some(path.to_string_lossy().into_owned());
            raw_mime = Some("image/png".to_string());
        }

        let clip = Clip {
            id: clip_id,
            content_hash,
            kind: classified.kind,
            text_content: effective_text,
            preview: classified.preview,
            source_app: payload.source_app.clone(),
            source_bundle_id: payload.source_bundle_id.clone(),
            language: classified.language.map(|l| l.as_str().to_string()),
            domain: classified.domain,
            color_hex: classified.color.as_ref().map(|c| c.hex.clone()),
            color_rgba: classified.color.as_ref().map(|c| c.rgba),
            image_width: classified.image_dimensions.map(|(w, _)| w),
            image_height: classified.image_dimensions.map(|(_, h)| h),
            file_paths: payload.file_paths.clone(),
            byte_size: hash_bytes.len() as u64,
            pinned: false,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };

        let mut stored = StoredClip::from_clip(clip, &self.device_id);
        stored.raw_blob_path = raw_blob_path;
        stored.raw_mime = raw_mime;

        let final_id = self
            .history
            .upsert_clip(&stored)
            .map_err(|e| format!("failed to upsert clip: {e}"))?;
        let _ = self.history.prune_unpinned(DEFAULT_MAX_UNPINNED);
        self.refresh_visible_clips()?;
        Ok(IngestOutcome::Stored(final_id))
    }

    /// Refreshes `visible_clips`, `collections`, and `vault_items` for the current tab & query.
    pub fn refresh_visible_clips(&mut self) -> Result<(), String> {
        self.collections = self
            .history
            .list_collections()
            .map_err(|e| format!("list_collections failed: {e}"))?;

        let mut filter = self.filter.clone();
        match &self.active_tab {
            ActiveTab::History => {
                filter.pinned_only = false;
                filter.collection_id = None;
            }
            ActiveTab::Favorites => {
                filter.pinned_only = true;
                filter.collection_id = None;
            }
            ActiveTab::Collection(id) => {
                filter.pinned_only = false;
                filter.collection_id = Some(id.clone());
            }
            ActiveTab::Vault => {
                self.vault_items = self
                    .vault
                    .list_items()
                    .map_err(|e| format!("list vault items failed: {e}"))?;
                self.visible_clips.clear();
                self.selected_index = self
                    .selected_index
                    .min(self.vault_items.len().saturating_sub(1));
                return Ok(());
            }
        }

        self.visible_clips = self
            .history
            .search_clips(&self.search_query, &filter, 200)
            .map_err(|e| format!("search_clips failed: {e}"))?;
        self.selected_index = self
            .selected_index
            .min(self.visible_clips.len().saturating_sub(1));
        Ok(())
    }

    pub fn set_tab(&mut self, tab: ActiveTab) -> Result<(), String> {
        self.active_tab = tab;
        self.selected_index = 0;
        self.refresh_visible_clips()
    }

    pub fn set_search_query(&mut self, query: String) -> Result<(), String> {
        self.search_query = query;
        self.selected_index = 0;
        self.refresh_visible_clips()
    }

    pub fn select_next(&mut self) {
        let len = self.current_list_len();
        if len > 0 {
            self.selected_index = (self.selected_index + 1).min(len - 1);
        }
    }

    pub fn select_prev(&mut self) {
        self.selected_index = self.selected_index.saturating_sub(1);
    }

    /// Switches to History (`0`) or a collection by 1-based shortcut (`⌘1..9`).
    pub fn select_collection_index(&mut self, one_based: usize) -> Result<(), String> {
        if one_based == 0 {
            return self.set_tab(ActiveTab::History);
        }
        if let Some(col) = self.collections.get(one_based - 1) {
            let id = col.collection.id.clone();
            self.set_tab(ActiveTab::Collection(id))
        } else {
            Ok(())
        }
    }

    pub fn current_list_len(&self) -> usize {
        if self.active_tab == ActiveTab::Vault {
            self.vault_items.len()
        } else {
            self.visible_clips.len()
        }
    }

    pub fn selected_clip(&self) -> Option<&StoredClip> {
        if self.active_tab == ActiveTab::Vault {
            None
        } else {
            self.visible_clips.get(self.selected_index)
        }
    }

    /// Soft-deletes the currently selected clip.
    pub fn delete_selected(&mut self) -> Result<bool, String> {
        let Some(clip_id) = self.selected_clip().map(|c| c.clip.id.clone()) else {
            return Ok(false);
        };
        let deleted = self
            .history
            .delete_clip(&clip_id, Self::now_ms(), &self.device_id)
            .map_err(|e| format!("delete_clip failed: {e}"))?;
        if deleted {
            self.toast_message = Some("Clip deleted (⌘Z to Undo)".to_string());
            self.refresh_visible_clips()?;
        }
        Ok(deleted)
    }

    /// Undoes the most recent soft-delete (`⌘Z`).
    pub fn undo_delete(&mut self) -> Result<Option<String>, String> {
        let restored = self
            .history
            .undo_last_delete(Self::now_ms(), &self.device_id)
            .map_err(|e| format!("undo_last_delete failed: {e}"))?;
        if let Some(ref clip) = restored {
            self.toast_message = Some("Restored deleted clip".to_string());
            self.refresh_visible_clips()?;
            return Ok(Some(clip.clip.id.clone()));
        }
        Ok(None)
    }

    /// Renames a clip's custom title.
    pub fn rename_clip(&mut self, clip_id: &str, new_title: Option<&str>) -> Result<bool, String> {
        let updated = self
            .history
            .set_clip_title(clip_id, new_title, Self::now_ms(), &self.device_id)
            .map_err(|e| format!("set_clip_title failed: {e}"))?;
        if updated {
            self.refresh_visible_clips()?;
        }
        Ok(updated)
    }

    /// Toggles pin/favorite state on the selected clip.
    pub fn toggle_pin(&mut self) -> Result<bool, String> {
        let Some((clip_id, pinned)) = self
            .selected_clip()
            .map(|c| (c.clip.id.clone(), c.clip.pinned))
        else {
            return Ok(false);
        };
        let ok = self
            .history
            .set_clip_pinned(&clip_id, !pinned, Self::now_ms(), &self.device_id)
            .map_err(|e| format!("set_clip_pinned failed: {e}"))?;
        if ok {
            self.refresh_visible_clips()?;
        }
        Ok(ok)
    }

    /// Creates a collection if needed and adds a clip to it.
    pub fn create_collection(
        &mut self,
        name: &str,
        color_hex: Option<&str>,
    ) -> Result<String, String> {
        let id = self.next_id("col");
        let now_ms = Self::now_ms();
        let col = StoredCollection::from_collection(
            Collection {
                id: id.clone(),
                name: name.to_string(),
                color_hex: color_hex.map(ToString::to_string),
                icon: Some("folder".to_string()),
                sort_order: self.collections.len() as i32,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
            },
            &self.device_id,
        );
        self.history
            .upsert_collection(&col)
            .map_err(|e| format!("upsert_collection failed: {e}"))?;
        self.refresh_visible_clips()?;
        Ok(id)
    }

    pub fn add_to_collection(&mut self, collection_id: &str, clip_id: &str) -> Result<(), String> {
        self.history
            .add_clip_to_collection(collection_id, clip_id, 0, Self::now_ms(), &self.device_id)
            .map_err(|e| format!("add_clip_to_collection failed: {e}"))?;
        self.refresh_visible_clips()
    }

    /// Strips tracking query parameters from the selected Link clip (ADR-011 explicit action).
    pub fn strip_selected_url(&mut self) -> Result<Option<String>, String> {
        let Some(selected) = self.selected_clip().cloned() else {
            return Ok(None);
        };
        if selected.clip.kind != ClipKind::Link {
            return Ok(None);
        }
        let Some(ref raw_url) = selected.clip.text_content else {
            return Ok(None);
        };
        let Some(cleaned) = strip_tracking_url(raw_url) else {
            return Ok(None);
        };
        let old_id = selected.clip.id.clone();
        let mut updated = selected;
        updated.clip.id = self.next_id("clip");
        updated.clip.text_content = Some(cleaned.clone());
        updated.clip.preview = cleaned.clone();
        updated.clip.content_hash = sha256_hex(cleaned.as_bytes());
        updated.clip.updated_at_ms = Self::now_ms();
        self.history
            .delete_clip(&old_id, Self::now_ms(), &self.device_id)
            .map_err(|e| format!("failed to replace original URL clip: {e}"))?;
        self.history
            .upsert_clip(&updated)
            .map_err(|e| format!("failed to save stripped URL: {e}"))?;
        self.toast_message = Some("Tracking parameters stripped".to_string());
        self.refresh_visible_clips()?;
        Ok(Some(cleaned))
    }

    /// Pastes the selected clip using `always_plain_text ^ shift_held` (ADR-011).
    pub fn paste_selected(
        &mut self,
        shift_held: bool,
        backend: &dyn ClipboardBackend,
    ) -> Result<PasteOutcome, String> {
        let Some(selected) = self.selected_clip().cloned() else {
            return Ok(PasteOutcome::NothingSelected);
        };
        let plain_text = resolve_plain_text(self.always_plain_text, shift_held);
        let text = selected.clip.text_content.as_deref();
        let file_paths = if plain_text {
            &[][..]
        } else {
            selected.clip.file_paths.as_slice()
        };

        self.policy
            .self_record
            .mark_self_write(Some(selected.clip.content_hash.clone()));
        backend
            .write_payload(text, None, None, None, file_paths, false, false)
            .map_err(|e| format!("clipboard write failed: {e}"))?;

        if backend.can_direct_paste() {
            backend
                .send_paste_shortcut()
                .map_err(|e| format!("direct paste failed: {e}"))?;
            self.panel_visible = false;
            Ok(PasteOutcome::DirectPasted {
                clip_id: selected.clip.id,
                plain_text,
            })
        } else {
            self.toast_message = Some("Copied! Grant Accessibility for Direct Paste".to_string());
            self.panel_visible = false;
            Ok(PasteOutcome::CopiedOnly {
                clip_id: selected.clip.id,
                plain_text,
            })
        }
    }

    /// Initializes or unlocks the encrypted Vault with a master password.
    pub fn unlock_vault(&mut self, password: &[u8], params: Argon2Params) -> Result<(), String> {
        let salt_bytes = match self
            .vault
            .get_meta("argon2_salt")
            .map_err(|e| format!("vault get_meta failed: {e}"))?
        {
            Some(bytes) if bytes.len() == 16 => {
                let mut arr = [0u8; 16];
                arr.copy_from_slice(&bytes);
                arr
            }
            _ => {
                let fresh = generate_salt().map_err(|e| format!("salt gen failed: {e}"))?;
                self.vault
                    .set_meta("argon2_salt", &fresh)
                    .map_err(|e| format!("vault set_meta salt failed: {e}"))?;
                fresh
            }
        };

        let key = derive_master_key(password, &salt_bytes, params)
            .map_err(|e| format!("argon2id derivation failed: {e}"))?;

        if let Some(canary_json) = self
            .vault
            .get_meta("canary")
            .map_err(|e| format!("vault get_meta canary failed: {e}"))?
        {
            let canary: Canary = serde_json::from_slice(&canary_json)
                .map_err(|e| format!("corrupt vault canary: {e}"))?;
            verify_canary(&key, &canary).map_err(|_| "Wrong master password".to_string())?;
        } else {
            let canary = create_canary(&key).map_err(|e| format!("create canary failed: {e}"))?;
            let bytes =
                serde_json::to_vec(&canary).map_err(|e| format!("serialize canary failed: {e}"))?;
            self.vault
                .set_meta("canary", &bytes)
                .map_err(|e| format!("store canary failed: {e}"))?;
        }

        self.vault_session.unlock(key, Instant::now());
        self.refresh_visible_clips()?;
        Ok(())
    }

    pub fn lock_vault(&mut self) {
        self.vault_session.lock_now();
        self.toast_message = Some("Vault locked".to_string());
    }

    /// Saves the active Secret Guard ephemeral secret into the encrypted Vault ("Simpan ke Vault").
    pub fn save_ephemeral_secret_to_vault(&mut self) -> Result<Option<String>, String> {
        let Some(secret) = self.ephemeral_secret.take() else {
            return Ok(None);
        };
        if self.vault_session.is_locked() {
            // Put it back so the user can unlock and retry.
            self.ephemeral_secret = Some(secret);
            return Err("Vault is locked — unlock Vault first".to_string());
        }
        let id = self.next_id("vault");
        let now_ms = Self::now_ms();
        let meta = VaultItemMeta {
            id: id.clone(),
            kind: VaultItemKind::ApiKey,
            created_at: now_ms,
        };
        let payload = VaultItemPayload::ApiKey {
            service: secret.kind.label().to_string(),
            key: Zeroizing::new(secret.raw.to_string()),
            environment: "captured".to_string(),
        };
        let encrypted = self
            .vault_session
            .encrypt_item(Instant::now(), &meta, &payload)
            .map_err(|e| format!("vault encrypt failed: {e}"))?;
        self.vault
            .upsert_item(&VaultItemRecord {
                id: id.clone(),
                kind: "api_key".to_string(),
                label: secret.kind.label().to_string(),
                encrypted_payload: encrypted.ciphertext,
                nonce: encrypted.nonce.to_vec(),
                created_at: now_ms,
                updated_at: now_ms,
                last_used_at: None,
            })
            .map_err(|e| format!("vault upsert failed: {e}"))?;
        self.toast_message = Some("Saved secret to encrypted Vault".to_string());
        self.refresh_visible_clips()?;
        Ok(Some(id))
    }

    /// Schedules 20-second Vault clipboard auto-clear after copying a secret.
    pub fn schedule_vault_clipboard_clear(&mut self, secret_text: &str) {
        let hash = sha256_hex(secret_text.as_bytes());
        self.vault_auto_clear
            .schedule_at(hash, Instant::now(), DEFAULT_VAULT_CLEAR_DURATION);
    }

    /// Checks idle timers: ephemeral secret 120s TTL, Vault 3-minute idle lock, and 20s clipboard auto-clear.
    pub fn check_idle_and_timers(
        &mut self,
        now: Instant,
        now_ms: i64,
        backend: Option<&dyn ClipboardBackend>,
    ) {
        if let Some(ref sec) = self.ephemeral_secret {
            if sec.is_expired(now_ms) {
                self.ephemeral_secret = None;
            }
        }
        self.vault_session.check_idle(now);

        if let Some(b) = backend {
            if self.vault_auto_clear.is_active() {
                let current_hash = b
                    .read_current()
                    .and_then(|p| p.plain_text)
                    .map(|t| sha256_hex(t.as_bytes()));
                if self
                    .vault_auto_clear
                    .should_clear(now, current_hash.as_deref())
                {
                    let _ = b.clear_clipboard();
                    self.vault_auto_clear.cancel();
                }
            }
        }
    }

    pub fn toggle_panel(&mut self) {
        self.panel_visible = !self.panel_visible;
        if !self.panel_visible {
            self.quick_look_open = false;
        }
    }

    /// Esc cascade: close Quick Look -> clear search query -> hide panel.
    pub fn handle_escape(&mut self) -> Result<(), String> {
        if self.quick_look_open {
            self.quick_look_open = false;
        } else if !self.search_query.is_empty() {
            self.set_search_query(String::new())?;
        } else {
            self.panel_visible = false;
        }
        Ok(())
    }

    pub fn toggle_quick_look(&mut self) {
        if self.selected_clip().is_some() {
            self.quick_look_open = !self.quick_look_open;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glaze_clipboard::MockClipboardBackend;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("glazeclip_ctrl_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn secret_guard_keeps_api_key_out_of_history_and_saves_to_vault() {
        let dir = temp_dir("secret_guard");
        let mut ctrl = AppController::open(&dir).unwrap();

        let payload = RawClipboardPayload {
            plain_text: Some("sk-proj-1234567890abcdefghijklmnopQRSTUV".to_string()),
            source_app: Some("Terminal".to_string()),
            ..RawClipboardPayload::default()
        };

        let outcome = ctrl
            .ingest_clipboard_payload(&payload, Instant::now())
            .unwrap();
        assert!(matches!(outcome, IngestOutcome::GuardedSecret(_)));
        assert_eq!(ctrl.history.count_active_clips().unwrap(), 0);
        assert!(ctrl.ephemeral_secret.is_some());

        // Unlock vault and save ephemeral secret
        ctrl.unlock_vault(b"test-master-pass", Argon2Params::fast_for_tests())
            .unwrap();
        let saved_id = ctrl.save_ephemeral_secret_to_vault().unwrap();
        assert!(saved_id.is_some());
        assert!(ctrl.ephemeral_secret.is_none());
        assert_eq!(ctrl.vault.count_items().unwrap(), 1);
        assert_eq!(ctrl.history.count_active_clips().unwrap(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn paste_undo_strip_url_and_escape_cascade() {
        let dir = temp_dir("paste_flow");
        let mut ctrl = AppController::open(&dir).unwrap();
        assert!(
            !ctrl.auto_strip_tracking_url,
            "ADR-011: auto-strip must default OFF"
        );

        let url = "https://example.com/auth?code=abc123&utm_source=twitter&fbclid=xyz";
        let payload = RawClipboardPayload {
            plain_text: Some(url.to_string()),
            source_app: Some("Safari".to_string()),
            ..RawClipboardPayload::default()
        };
        let outcome = ctrl
            .ingest_clipboard_payload(&payload, Instant::now())
            .unwrap();
        assert!(matches!(outcome, IngestOutcome::Stored(_)));
        assert_eq!(ctrl.visible_clips.len(), 1);

        // Explicit strip tracking URL
        let cleaned = ctrl.strip_selected_url().unwrap().unwrap();
        assert_eq!(cleaned, "https://example.com/auth?code=abc123");

        // Paste with Shift held (plain text XOR)
        let backend = MockClipboardBackend::new();
        let paste = ctrl.paste_selected(true, &backend).unwrap();
        assert!(matches!(
            paste,
            PasteOutcome::DirectPasted {
                plain_text: true,
                ..
            }
        ));
        assert_eq!(backend.paste_count(), 1);

        // Delete & Undo
        assert!(ctrl.delete_selected().unwrap());
        assert_eq!(ctrl.visible_clips.len(), 0);
        assert!(ctrl.undo_delete().unwrap().is_some());
        assert_eq!(ctrl.visible_clips.len(), 1);

        // Escape cascade
        ctrl.panel_visible = true;
        ctrl.quick_look_open = true;
        ctrl.set_search_query("example".to_string()).unwrap();
        ctrl.handle_escape().unwrap();
        assert!(!ctrl.quick_look_open);
        assert_eq!(ctrl.search_query, "example");
        ctrl.handle_escape().unwrap();
        assert!(ctrl.search_query.is_empty());
        assert!(ctrl.panel_visible);
        ctrl.handle_escape().unwrap();
        assert!(!ctrl.panel_visible);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
