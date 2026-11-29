//! Shared pure-Rust application controller for GlazeClip (macOS & Windows).

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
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
use glaze_core::theme::{
    AccentPreset, ColorMode, GlazeTheme, PanelEdge, PanelFrameMode, ShelfDensity, ThemePalette,
};
use glaze_core::transform::{resolve_plain_text, strip_tracking_url};
use glaze_crypto::{
    create_canary, derive_master_key, generate_salt, verify_canary, Argon2Params, Canary,
    VaultItemKind, VaultItemMeta, VaultItemPayload, VaultSession,
};
use glaze_storage::{
    BlobManager, HistoryStore, StoredClip, StoredCollection, VaultItemRecord, VaultStore,
};
use glaze_sync::{DeviceIdentity, PairingOffer};
use glaze_updater::UpdateScheduler;
use zeroize::Zeroizing;

use crate::settings::{AppSettings, SettingsSection};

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
    pub settings: AppSettings,
    pub active_tab: ActiveTab,
    pub search_query: String,
    pub search_expanded: bool,
    pub settings_open: bool,
    pub active_settings_section: SettingsSection,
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

        let settings = AppSettings::load_from_store(&history);
        let dark_mode_override = match settings.color_mode {
            ColorMode::System => None,
            ColorMode::Dark => Some(true),
            ColorMode::Light => Some(false),
        };
        let always_plain_text = settings.always_plain_text;
        let auto_strip_tracking_url = settings.auto_strip_tracking_url;
        let launch_at_login = settings.launch_at_login;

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
            settings,
            active_tab: ActiveTab::History,
            search_query: String::new(),
            search_expanded: false,
            settings_open: false,
            active_settings_section: SettingsSection::General,
            filter: ClipFilter::default(),
            visible_clips: Vec::new(),
            collections: Vec::new(),
            vault_items: Vec::new(),
            selected_index: 0,
            always_plain_text,
            auto_strip_tracking_url, // Default OFF per ADR-011
            reduce_transparency: false,
            reduce_motion: false,
            dark_mode_override,
            panel_visible: false,
            quick_look_open: false,
            launch_at_login,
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
        let mut blob_path = None;
        let mut raw_blob_path = None;
        let mut raw_mime = None;
        let mut thumb_path = None;
        let mut image_width = classified.image_dimensions.map(|(w, _)| w);
        let mut image_height = classified.image_dimensions.map(|(_, h)| h);
        if let Some(ref img) = payload.image_bytes {
            let path = self
                .blobs
                .write_blob(&content_hash, img)
                .map_err(|e| format!("failed to write image blob: {e}"))?;
            let path_str = path.to_string_lossy().into_owned();
            blob_path = Some(path_str.clone());
            raw_blob_path = Some(path_str);
            raw_mime = Some("image/png".to_string());

            if let Ok((tp, tw, th)) = self.blobs.write_thumbnail_png(&content_hash, img) {
                thumb_path = Some(tp.to_string_lossy().into_owned());
                if image_width.is_none() {
                    image_width = Some(tw);
                }
                if image_height.is_none() {
                    image_height = Some(th);
                }
            }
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
            image_width,
            image_height,
            file_paths: payload.file_paths.clone(),
            byte_size: hash_bytes.len() as u64,
            pinned: false,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };

        let mut stored = StoredClip::from_clip(clip, &self.device_id);
        stored.blob_path = blob_path;
        stored.raw_blob_path = raw_blob_path;
        stored.raw_mime = raw_mime;
        stored.thumb_path = thumb_path;

        let final_id = self
            .history
            .upsert_clip(&stored)
            .map_err(|e| format!("failed to upsert clip: {e}"))?;
        let _ = self.history.prune_unpinned(self.settings.max_history_clips);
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
            if self.should_hide_after_paste() {
                self.panel_visible = false;
            }
            Ok(PasteOutcome::DirectPasted {
                clip_id: selected.clip.id,
                plain_text,
            })
        } else {
            self.toast_message = Some("Copied! Grant Accessibility for Direct Paste".to_string());
            if self.should_hide_after_paste() {
                self.panel_visible = false;
            }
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

    /// Esc cascade: close Quick Look -> clear search query -> collapse search -> hide panel.
    pub fn handle_escape(&mut self) -> Result<(), String> {
        if self.quick_look_open {
            self.quick_look_open = false;
        } else if !self.search_query.is_empty() {
            self.set_search_query(String::new())?;
        } else if self.search_expanded {
            self.search_expanded = false;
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

    // -------------------------------------------------------------------------
    // v0.2 Settings, Theme, Dock, Pinboards, and Sync Helpers
    // -------------------------------------------------------------------------

    /// Persists the current [`AppSettings`] to `history.db`.
    pub fn save_settings(&self) -> Result<(), String> {
        self.settings.save_to_store(&self.history)
    }

    /// Resolves the active [`ThemePalette`] from user settings and OS state.
    pub fn palette(&self, system_dark: bool) -> ThemePalette {
        ThemePalette::resolve(
            self.settings.theme,
            self.settings.color_mode,
            self.settings.accent,
            system_dark,
            self.reduce_transparency,
            self.settings.frame_mode,
        )
    }

    pub fn set_theme(&mut self, theme: GlazeTheme) {
        self.settings.theme = theme;
        let _ = self.save_settings();
    }

    pub fn set_color_mode(&mut self, mode: ColorMode) {
        self.settings.color_mode = mode;
        self.dark_mode_override = match mode {
            ColorMode::System => None,
            ColorMode::Dark => Some(true),
            ColorMode::Light => Some(false),
        };
        let _ = self.save_settings();
    }

    pub fn set_accent(&mut self, accent: AccentPreset) {
        self.settings.accent = accent;
        let _ = self.save_settings();
    }

    pub fn set_panel_edge(&mut self, edge: PanelEdge) {
        self.settings.panel_edge = edge;
        let _ = self.save_settings();
    }

    pub fn cycle_panel_edge(&mut self) -> PanelEdge {
        let next = self.settings.panel_edge.next();
        self.settings.panel_edge = next;
        let _ = self.save_settings();
        next
    }

    pub fn set_frame_mode(&mut self, mode: PanelFrameMode) {
        self.settings.frame_mode = mode;
        let _ = self.save_settings();
    }

    pub fn set_density(&mut self, density: ShelfDensity) {
        self.settings.density = density;
        let _ = self.save_settings();
    }

    pub fn toggle_panel_pinned(&mut self) -> bool {
        self.settings.panel_pinned = !self.settings.panel_pinned;
        let _ = self.save_settings();
        self.settings.panel_pinned
    }

    pub fn set_always_plain_text(&mut self, val: bool) {
        self.settings.always_plain_text = val;
        self.always_plain_text = val;
        let _ = self.save_settings();
    }

    pub fn set_auto_strip_tracking_url(&mut self, val: bool) {
        self.settings.auto_strip_tracking_url = val;
        self.auto_strip_tracking_url = val;
        let _ = self.save_settings();
    }

    pub fn set_max_history_clips(&mut self, limit: usize) {
        self.settings.max_history_clips = limit;
        let _ = self.save_settings();
    }

    pub fn set_launch_at_login(&mut self, val: bool) {
        self.settings.launch_at_login = val;
        self.launch_at_login = val;
        let _ = self.save_settings();
    }

    /// Cycles the active clip kind filter:
    /// `None -> Text -> Link -> Image -> Code -> Color -> File -> None`.
    pub fn cycle_kind_filter(&mut self) -> Option<ClipKind> {
        self.filter.kind = match self.filter.kind {
            None => Some(ClipKind::Text),
            Some(ClipKind::Text) => Some(ClipKind::Link),
            Some(ClipKind::Link) => Some(ClipKind::Image),
            Some(ClipKind::Image) => Some(ClipKind::Code),
            Some(ClipKind::Code) => Some(ClipKind::Color),
            Some(ClipKind::Color) => Some(ClipKind::File),
            Some(ClipKind::File) => None,
        };
        self.selected_index = 0;
        let _ = self.refresh_visible_clips();
        self.filter.kind
    }

    /// Creates a new colored Pinboard (e.g. `"Pinboard 1"`) with a rotating accent color.
    pub fn create_quick_pinboard(&mut self) -> Result<String, String> {
        const PINBOARD_COLORS: &[&str] = &[
            "#06B6D4", "#6366F1", "#8B5CF6", "#F59E0B", "#10B981", "#F43F5E", "#FB7185",
        ];
        let idx = self.collections.len();
        let name = format!("Pinboard {}", idx + 1);
        let color = PINBOARD_COLORS[idx % PINBOARD_COLORS.len()];
        self.create_collection(&name, Some(color))
    }

    /// Soft-deletes a collection (pinboard) and switches back to History if it was active.
    pub fn delete_collection(&mut self, id: &str) -> Result<bool, String> {
        let deleted = self
            .history
            .delete_collection(id, Self::now_ms(), &self.device_id)
            .map_err(|e| format!("delete_collection failed: {e}"))?;
        if deleted {
            if self.active_tab == ActiveTab::Collection(id.to_string()) {
                self.active_tab = ActiveTab::History;
                self.selected_index = 0;
            }
            self.refresh_visible_clips()?;
        }
        Ok(deleted)
    }

    /// Clears all unpinned clips not belonging to any collection.
    pub fn clear_unpinned_history(&mut self) -> Result<usize, String> {
        let removed = self
            .history
            .prune_unpinned(0)
            .map_err(|e| format!("clear_unpinned_history failed: {e}"))?;
        self.refresh_visible_clips()?;
        Ok(removed)
    }

    /// Returns `true` when the panel should automatically hide after pasting.
    pub fn should_hide_after_paste(&self) -> bool {
        !self.settings.panel_pinned
    }

    /// Lazily generates and returns the active LAN pairing offer for `port`.
    pub fn ensure_pairing_offer(&mut self, port: u16) -> &PairingOffer {
        if self.active_pairing_offer.is_none() {
            let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
            let offer = PairingOffer::create(&self.device_identity, vec![addr])
                .expect("PairingOffer::create with valid DeviceIdentity should succeed");
            self.active_pairing_offer = Some(offer);
        }
        self.active_pairing_offer
            .as_ref()
            .expect("active_pairing_offer initialized")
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
        ctrl.search_expanded = true;
        ctrl.set_search_query("example".to_string()).unwrap();
        ctrl.handle_escape().unwrap();
        assert!(!ctrl.quick_look_open);
        assert_eq!(ctrl.search_query, "example");
        ctrl.handle_escape().unwrap();
        assert!(ctrl.search_query.is_empty());
        assert!(ctrl.search_expanded);
        assert!(ctrl.panel_visible);
        ctrl.handle_escape().unwrap();
        assert!(!ctrl.search_expanded);
        assert!(ctrl.panel_visible);
        ctrl.handle_escape().unwrap();
        assert!(!ctrl.panel_visible);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v02_settings_pin_thumb_pinboards_and_pairing() {
        let dir = temp_dir("v02_features");
        {
            let mut ctrl = AppController::open(&dir).unwrap();
            ctrl.set_theme(GlazeTheme::ObsidianCeramic);
            ctrl.set_color_mode(ColorMode::Dark);
            ctrl.set_accent(AccentPreset::Emerald);
            ctrl.set_panel_edge(PanelEdge::Left);
            assert_eq!(ctrl.cycle_panel_edge(), PanelEdge::Top);
            ctrl.set_frame_mode(PanelFrameMode::FlushDocked);
            ctrl.set_density(ShelfDensity::Spacious);
            assert!(ctrl.toggle_panel_pinned());
            assert!(!ctrl.should_hide_after_paste());
            ctrl.set_always_plain_text(true);
            ctrl.set_auto_strip_tracking_url(true);
            ctrl.set_max_history_clips(250);
            ctrl.set_launch_at_login(true);

            // Pinned panel stays visible after paste
            let payload = RawClipboardPayload {
                plain_text: Some("pinned paste test".to_string()),
                ..RawClipboardPayload::default()
            };
            ctrl.ingest_clipboard_payload(&payload, Instant::now())
                .unwrap();
            ctrl.panel_visible = true;
            let backend = MockClipboardBackend::new();
            ctrl.paste_selected(false, &backend).unwrap();
            assert!(ctrl.panel_visible);

            // Quick pinboard & delete
            let pb_id = ctrl.create_quick_pinboard().unwrap();
            assert_eq!(ctrl.collections.len(), 1);
            assert_eq!(ctrl.collections[0].collection.name, "Pinboard 1");
            ctrl.set_tab(ActiveTab::Collection(pb_id.clone())).unwrap();
            assert!(ctrl.delete_collection(&pb_id).unwrap());
            assert_eq!(ctrl.active_tab, ActiveTab::History);
            assert!(ctrl.collections.is_empty());

            // Cycle kind filter
            assert_eq!(ctrl.cycle_kind_filter(), Some(ClipKind::Text));
            assert_eq!(ctrl.cycle_kind_filter(), Some(ClipKind::Link));

            // Clear unpinned history
            ctrl.filter.kind = None;
            assert_eq!(ctrl.clear_unpinned_history().unwrap(), 1);
            assert!(ctrl.visible_clips.is_empty());

            // Image thumbnail generation on ingest
            ctrl.policy = ClipboardPolicy::new();
            let seed_hash = sha256_hex(b"ctrl-img-seed");
            let rgba = vec![200u8; 32 * 32 * 4];
            let (seed_path, _, _) = ctrl
                .blobs
                .write_thumbnail_rgba(&seed_hash, &rgba, 32, 32)
                .unwrap();
            let png_bytes = std::fs::read(&seed_path).unwrap();
            let img_payload = RawClipboardPayload {
                image_bytes: Some(png_bytes),
                source_app: Some("Preview".to_string()),
                ..RawClipboardPayload::default()
            };
            let outcome = ctrl
                .ingest_clipboard_payload(&img_payload, Instant::now())
                .unwrap();
            assert!(
                matches!(outcome, IngestOutcome::Stored(_)),
                "expected Stored, got {outcome:?}"
            );
            let stored = &ctrl.visible_clips[0];
            assert!(stored.blob_path.is_some());
            assert!(stored.raw_blob_path.is_some());
            assert!(stored.thumb_path.is_some());
            assert_eq!(stored.clip.image_width, Some(32));
            assert_eq!(stored.clip.image_height, Some(32));

            // Pairing offer
            let offer = ctrl.ensure_pairing_offer(54321);
            assert_eq!(offer.pin.len(), 6);
        }

        // Reopen and verify persistence & synced fields
        let reopened = AppController::open(&dir).unwrap();
        assert_eq!(reopened.settings.theme, GlazeTheme::ObsidianCeramic);
        assert_eq!(reopened.settings.panel_edge, PanelEdge::Top);
        assert_eq!(reopened.settings.max_history_clips, 250);
        assert!(reopened.settings.panel_pinned);
        assert!(reopened.always_plain_text);
        assert!(reopened.auto_strip_tracking_url);
        assert!(reopened.launch_at_login);
        assert_eq!(reopened.dark_mode_override, Some(true));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
