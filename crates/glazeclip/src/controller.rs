//! Shared pure-Rust application controller for GlazeClip (macOS & Windows).

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use glaze_clipboard::{
    ClipboardBackend, ClipboardPolicy, DropReason, VaultAutoClear, DEFAULT_VAULT_CLEAR_DURATION,
};
use glaze_core::classify::classify_payload;
use glaze_core::glass::{accent_for_kind, GlassTokens};
use glaze_core::hash::sha256_hex;
use glaze_core::icons::GlazeIcon;
use glaze_core::link_preview::is_safe_public_preview_url;
use glaze_core::model::{Clip, ClipFilter, ClipKind, Collection, RawClipboardPayload, Rgba};
use glaze_core::secret_guard::{guard_secret, EphemeralSecret};
use glaze_core::theme::{
    AccentPreset, ColorMode, GlazeTheme, PanelEdge, PanelFrameMode, ShelfDensity, ThemePalette,
};
use glaze_core::transform::{
    apply_text_transform, resolve_plain_text, strip_tracking_url, TextTransform,
};
use glaze_crypto::{
    create_canary, derive_master_key, generate_salt, is_recovery_passkey,
    unwrap_master_key_with_passkey, verify_canary, Argon2Params, Canary, EncryptedVaultRecord,
    MasterKey, RecoveryPasskeyWrap, VaultItemKind, VaultItemMeta, VaultItemPayload, VaultSession,
};
use glaze_storage::{
    BlobManager, HistoryStore, StoredClip, StoredCollection, SyncChanges, SyncPeer,
    VaultItemRecord, VaultStore,
};
use glaze_sync::{detect_local_ipv4s, DeviceIdentity, PairingOffer};
use glaze_updater::UpdateScheduler;
use zeroize::Zeroizing;

use crate::control::{ControlAction, LocalControl};
use crate::link_fetcher::{LinkFetchJob, LinkFetchResult};
use crate::settings::{AppSettings, SettingsSection};

/// Origin operating system of a clipboard entry, derived from its OS-prefixed `device_id` (ADR-042).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipOriginOs {
    MacOs,
    Windows,
}

impl ClipOriginOs {
    /// Returns the OS of the currently running GlazeClip binary.
    pub const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else {
            Self::MacOs
        }
    }

    /// Crisp monochrome vector icon representing this origin platform.
    pub const fn icon(self) -> GlazeIcon {
        match self {
            Self::MacOs => GlazeIcon::PlatformMac,
            Self::Windows => GlazeIcon::PlatformWindows,
        }
    }

    /// Human-readable short platform label for sync toasts and tooltips.
    pub const fn label(self) -> &'static str {
        match self {
            Self::MacOs => "Mac",
            Self::Windows => "Windows",
        }
    }

    /// Parses a Tailscale OS string (`"macos"`, `"windows"`) into a [`ClipOriginOs`].
    pub fn from_os_str(os: &str) -> Self {
        if os.trim().eq_ignore_ascii_case("windows") {
            Self::Windows
        } else {
            Self::MacOs
        }
    }
}

/// Resolves `(origin_os, is_remote)` for a clip's `device_id` compared to `local_device_id`.
pub fn clip_origin_os(clip_device_id: &str, local_device_id: &str) -> (ClipOriginOs, bool) {
    let origin = if clip_device_id.starts_with("macos-") {
        ClipOriginOs::MacOs
    } else if clip_device_id.starts_with("windows-") {
        ClipOriginOs::Windows
    } else {
        ClipOriginOs::current()
    };
    let is_remote = !clip_device_id.is_empty()
        && clip_device_id != local_device_id
        && !clip_device_id.starts_with("glaze-");
    (origin, is_remote)
}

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
    pub paste_queue: Vec<String>,
    pub detail_clip_id: Option<String>,
    pub edit_clip_id: Option<String>,
    pub pending_link_jobs: Vec<LinkFetchJob>,
    /// Session-wide Vault secret reveal flag (initialized from `!settings.mask_vault_secrets`,
    /// auto-reset on lock or dock hide per ADR-041).
    pub vault_reveal_all: bool,
    /// Per-card Vault reveal XOR overrides (flipping an individual card via its Eye icon).
    vault_toggled_ids: HashSet<String>,
    /// RAM-only zeroized cache of decrypted Smart Safe Previews (<= 2 lines, <= 36 chars).
    vault_preview_cache: HashMap<String, Zeroizing<String>>,
    /// Monotonic counter bumped on local clip/pinboard mutations so `SyncEngine` pushes immediately.
    pub sync_dirty_gen: u64,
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
        let vault_reveal_all = !settings.mask_vault_secrets;

        let (device_id, device_identity) = load_or_create_persistent_identity(&history)?;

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
            paste_queue: Vec::new(),
            detail_clip_id: None,
            edit_clip_id: None,
            pending_link_jobs: Vec::new(),
            vault_reveal_all,
            vault_toggled_ids: HashSet::new(),
            vault_preview_cache: HashMap::new(),
            sync_dirty_gen: 0,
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
        if classified.kind == ClipKind::Link && self.settings.fetch_link_previews {
            if let Some(ref raw_url) = stored.clip.text_content {
                let trimmed_url = raw_url.trim();
                if is_safe_public_preview_url(trimmed_url)
                    && !self.pending_link_jobs.iter().any(|j| j.clip_id == final_id)
                {
                    self.pending_link_jobs.push(LinkFetchJob {
                        clip_id: final_id.clone(),
                        content_hash: stored.clip.content_hash.clone(),
                        url: trimmed_url.to_string(),
                    });
                }
            }
        }
        let _ = self.history.prune_unpinned(self.settings.max_history_clips);
        self.sync_dirty_gen = self.sync_dirty_gen.wrapping_add(1);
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

    fn ordered_tabs(&self) -> Vec<ActiveTab> {
        let mut tabs = Vec::with_capacity(3 + self.collections.len());
        tabs.push(ActiveTab::History);
        tabs.push(ActiveTab::Favorites);
        for col in &self.collections {
            tabs.push(ActiveTab::Collection(col.collection.id.clone()));
        }
        tabs.push(ActiveTab::Vault);
        tabs
    }

    /// Cycles forward through `History -> Favorites -> Collection(0..N) -> Vault -> History`
    /// (`Tab` / `⌘]`).
    pub fn cycle_tab_next(&mut self) -> Result<(), String> {
        let tabs = self.ordered_tabs();
        let next = match tabs.iter().position(|t| *t == self.active_tab) {
            Some(pos) => tabs[(pos + 1) % tabs.len()].clone(),
            None => ActiveTab::History,
        };
        self.set_tab(next)
    }

    /// Cycles backward through `History <- Favorites <- Collection(0..N) <- Vault <- History`
    /// (`⇧Tab` / `⌘[`).
    pub fn cycle_tab_prev(&mut self) -> Result<(), String> {
        let tabs = self.ordered_tabs();
        let prev = match tabs.iter().position(|t| *t == self.active_tab) {
            Some(pos) => tabs[(pos + tabs.len() - 1) % tabs.len()].clone(),
            None => ActiveTab::History,
        };
        self.set_tab(prev)
    }

    pub fn set_search_query(&mut self, query: String) -> Result<(), String> {
        self.search_query = query;
        self.selected_index = 0;
        self.refresh_visible_clips()
    }

    /// Jumps selection to index 0 (newest clip).
    pub fn select_first(&mut self) {
        self.selected_index = 0;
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

    /// Switches to History (`0`) or a collection by 1-based shortcut.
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

    /// Soft-deletes the clip at `idx` (`⌫` / card context menu).
    pub fn delete_clip_by_index(&mut self, idx: usize) -> Result<bool, String> {
        if self.active_tab == ActiveTab::Vault {
            return Ok(false);
        }
        let Some(clip_id) = self.visible_clips.get(idx).map(|c| c.clip.id.clone()) else {
            return Ok(false);
        };
        let deleted = self
            .history
            .delete_clip(&clip_id, Self::now_ms(), &self.device_id)
            .map_err(|e| format!("delete_clip failed: {e}"))?;
        if deleted {
            self.paste_queue.retain(|id| id != &clip_id);
            if self.detail_clip_id.as_deref() == Some(clip_id.as_str()) {
                self.detail_clip_id = None;
            }
            if self.edit_clip_id.as_deref() == Some(clip_id.as_str()) {
                self.edit_clip_id = None;
            }
            self.toast_message = Some("Clip deleted (⌘Z to Undo)".to_string());
            self.mark_sync_dirty();
            self.refresh_visible_clips()?;
        }
        Ok(deleted)
    }

    /// Soft-deletes the currently selected clip.
    pub fn delete_selected(&mut self) -> Result<bool, String> {
        self.delete_clip_by_index(self.selected_index)
    }

    /// Undoes the most recent soft-delete (`⌘Z`).
    pub fn undo_delete(&mut self) -> Result<Option<String>, String> {
        let restored = self
            .history
            .undo_last_delete(Self::now_ms(), &self.device_id)
            .map_err(|e| format!("undo_last_delete failed: {e}"))?;
        if let Some(ref clip) = restored {
            self.toast_message = Some("Restored deleted clip".to_string());
            self.mark_sync_dirty();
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

    /// Toggles pin/favorite state on the clip at `idx` (`⌘L` / card context menu).
    pub fn toggle_pin_by_index(&mut self, idx: usize) -> Result<bool, String> {
        if self.active_tab == ActiveTab::Vault {
            return Ok(false);
        }
        let Some((clip_id, pinned)) = self
            .visible_clips
            .get(idx)
            .map(|c| (c.clip.id.clone(), c.clip.pinned))
        else {
            return Ok(false);
        };
        let ok = self
            .history
            .set_clip_pinned(&clip_id, !pinned, Self::now_ms(), &self.device_id)
            .map_err(|e| format!("set_clip_pinned failed: {e}"))?;
        if ok {
            self.toast_message = Some(
                if !pinned {
                    "Pinned to Favorites"
                } else {
                    "Removed from Favorites"
                }
                .to_string(),
            );
            self.mark_sync_dirty();
            self.refresh_visible_clips()?;
        }
        Ok(ok)
    }

    /// Carries out a request of local control (ADR-044). The Vault is not reachable from here.
    pub fn apply_control_action(
        &mut self,
        action: &ControlAction,
        backend: &dyn ClipboardBackend,
    ) -> Result<(), &'static str> {
        if !self.settings.allow_local_control {
            return Err("off");
        }
        match action {
            ControlAction::Pin { id, pinned } => {
                let ok = self
                    .history
                    .set_clip_pinned(id, *pinned, Self::now_ms(), &self.device_id)
                    .map_err(|_| "failed")?;
                if !ok {
                    return Err("not_found");
                }
                self.mark_sync_dirty();
                self.refresh_visible_clips().map_err(|_| "failed")
            }
            ControlAction::Copy { id } => {
                let clip = self
                    .history
                    .get_clip(id, false)
                    .map_err(|_| "failed")?
                    .ok_or("not_found")?;
                self.write_clip_to_clipboard(&clip, false, backend)
                    .map_err(|_| "failed")
            }
        }
    }

    /// Starts or stops local control so that it matches the setting, and answers what waits.
    /// Called from the UI thread's poll timer. Returns `true` if the shelf changed.
    pub fn poll_local_control(
        &mut self,
        control: &mut Option<LocalControl>,
        backend: &dyn ClipboardBackend,
    ) -> bool {
        if !self.settings.allow_local_control {
            *control = None;
            return false;
        }
        if control.is_none() {
            *control = LocalControl::start(&self.data_dir).ok();
        }
        let requests = control
            .as_ref()
            .map(LocalControl::drain)
            .unwrap_or_default();
        let mut changed = false;
        for request in requests {
            if request.expired() {
                continue;
            }
            let result = self.apply_control_action(&request.action, backend);
            changed |= result.is_ok();
            request.answer(result);
        }
        changed
    }

    /// Toggles pin/favorite state on the selected clip.
    pub fn toggle_pin(&mut self) -> Result<bool, String> {
        self.toggle_pin_by_index(self.selected_index)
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
        self.mark_sync_dirty();
        self.refresh_visible_clips()?;
        Ok(id)
    }

    pub fn add_to_collection(&mut self, collection_id: &str, clip_id: &str) -> Result<(), String> {
        self.history
            .add_clip_to_collection(collection_id, clip_id, 0, Self::now_ms(), &self.device_id)
            .map_err(|e| format!("add_clip_to_collection failed: {e}"))?;
        self.refresh_visible_clips()
    }

    /// Adds the clip at `idx` to the collection with `collection_id` (card context menu).
    pub fn add_clip_by_index_to_collection(
        &mut self,
        idx: usize,
        collection_id: &str,
    ) -> Result<bool, String> {
        if self.active_tab == ActiveTab::Vault {
            return Ok(false);
        }
        let Some(clip_id) = self.visible_clips.get(idx).map(|c| c.clip.id.clone()) else {
            return Ok(false);
        };
        let col_name = self
            .collections
            .iter()
            .find(|c| c.collection.id == collection_id)
            .map(|c| c.collection.name.clone());
        self.add_to_collection(collection_id, &clip_id)?;
        self.toast_message = Some(match col_name {
            Some(name) => format!("Added to {name}"),
            None => "Added to collection".to_string(),
        });
        Ok(true)
    }

    /// Applies a [`TextTransform`] to the clip at `idx`, updates history when the text changes,
    /// writes the transformed string to the clipboard with `SelfRecordGuard`, and sets a toast.
    pub fn apply_transform_by_index(
        &mut self,
        idx: usize,
        transform: TextTransform,
        backend: &dyn ClipboardBackend,
    ) -> Result<Option<String>, String> {
        if self.active_tab == ActiveTab::Vault {
            return Ok(None);
        }
        let Some(selected) = self.visible_clips.get(idx).cloned() else {
            return Ok(None);
        };
        let Some(ref raw_text) = selected.clip.text_content else {
            return Ok(None);
        };
        let transformed = apply_text_transform(raw_text, transform);
        let new_hash = sha256_hex(transformed.as_bytes());

        self.policy
            .self_record
            .mark_self_write(Some(new_hash.clone()));
        backend
            .write_payload(Some(&transformed), None, None, None, &[], true, false)
            .map_err(|e| format!("clipboard write failed: {e}"))?;

        if transformed != *raw_text {
            let old_id = selected.clip.id.clone();
            let now_ms = Self::now_ms();
            let mut updated = selected;
            updated.clip.id = self.next_id("clip");
            updated.clip.text_content = Some(transformed.clone());
            updated.clip.preview = transformed.chars().take(240).collect();
            updated.clip.content_hash = new_hash;
            updated.clip.byte_size = transformed.len() as u64;
            updated.clip.updated_at_ms = now_ms;
            self.history
                .delete_clip(&old_id, now_ms, &self.device_id)
                .map_err(|e| format!("failed to replace original clip: {e}"))?;
            self.history
                .upsert_clip(&updated)
                .map_err(|e| format!("failed to save transformed clip: {e}"))?;
            self.refresh_visible_clips()?;
        }

        self.toast_message = Some(format!("{} — Copied", transform.display_name()));
        Ok(Some(transformed))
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

    fn write_clip_to_clipboard(
        &mut self,
        clip: &StoredClip,
        plain_text: bool,
        backend: &dyn ClipboardBackend,
    ) -> Result<(), String> {
        let text = clip.clip.text_content.as_deref();
        let image_bytes = if plain_text {
            None
        } else {
            clip.blob_path
                .as_deref()
                .and_then(|p| std::fs::read(p).ok())
        };
        let file_paths = if plain_text {
            &[][..]
        } else {
            clip.clip.file_paths.as_slice()
        };

        self.policy
            .self_record
            .mark_self_write(Some(clip.clip.content_hash.clone()));
        backend
            .write_payload(
                text,
                None,
                None,
                image_bytes.as_deref(),
                file_paths,
                plain_text,
                false,
            )
            .map_err(|e| format!("clipboard write failed: {e}"))
    }

    /// Copies the clip at `idx` to the clipboard with `SelfRecordGuard` and shows a toast,
    /// without synthesizing Cmd+V / Ctrl+V or closing the panel (`⌘C` / `⇧⌘C`).
    pub fn copy_clip_by_index(
        &mut self,
        idx: usize,
        shift_held: bool,
        backend: &dyn ClipboardBackend,
    ) -> Result<PasteOutcome, String> {
        if self.active_tab == ActiveTab::Vault {
            return Ok(PasteOutcome::NothingSelected);
        }
        let Some(selected) = self.visible_clips.get(idx).cloned() else {
            return Ok(PasteOutcome::NothingSelected);
        };
        self.selected_index = idx;
        let plain_text = resolve_plain_text(self.always_plain_text, shift_held);
        self.write_clip_to_clipboard(&selected, plain_text, backend)?;
        self.toast_message = Some(
            if plain_text {
                "Copied as Plain Text"
            } else {
                "Copied"
            }
            .to_string(),
        );
        Ok(PasteOutcome::CopiedOnly {
            clip_id: selected.clip.id,
            plain_text,
        })
    }

    /// Selects the clip at `idx` (newest-order index) and pastes it immediately
    /// (`⌘1`–`⌘9` / `⇧⌘1`–`⇧⌘9`).
    pub fn paste_clip_by_index(
        &mut self,
        idx: usize,
        shift_held: bool,
        backend: &dyn ClipboardBackend,
    ) -> Result<PasteOutcome, String> {
        if self.active_tab == ActiveTab::Vault || idx >= self.visible_clips.len() {
            return Ok(PasteOutcome::NothingSelected);
        }
        self.selected_index = idx;
        self.paste_selected(shift_held, backend)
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
        self.write_clip_to_clipboard(&selected, plain_text, backend)?;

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

    /// Returns `true` if the encrypted Vault already has a master password canary initialized.
    pub fn vault_is_initialized(&self) -> bool {
        self.vault.get_meta("canary").ok().flatten().is_some()
    }

    /// Initializes or unlocks the encrypted Vault with a master password, returning a zeroizing
    /// copy of the 32-byte derived master key (for optional OS Keychain sealing).
    pub fn unlock_vault_returning_key(
        &mut self,
        password: &[u8],
        params: Argon2Params,
    ) -> Result<Zeroizing<[u8; 32]>, String> {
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

        let exported = Zeroizing::new(*key.as_bytes());
        self.vault_session.unlock(key, Instant::now());
        self.clear_vault_reveal_state();
        self.toast_message = Some("Vault unlocked".to_string());
        self.refresh_visible_clips()?;
        Ok(exported)
    }

    /// Initializes or unlocks the encrypted Vault with a master password.
    pub fn unlock_vault(&mut self, password: &[u8], params: Argon2Params) -> Result<(), String> {
        self.unlock_vault_returning_key(password, params)
            .map(|_| ())
    }

    /// Returns `true` if an offline Recovery Passkey wrap (`glaze-pk-…`) is stored in `vault.db`.
    pub fn has_recovery_passkey(&self) -> bool {
        self.vault
            .get_meta("recovery_passkey_wrap")
            .ok()
            .flatten()
            .is_some()
    }

    /// Generates a new offline Recovery Passkey (`glaze-pk-…`) while the Vault is unlocked,
    /// AEAD-wraps the active `MasterKey` under it, persists the wrap in `vault.db`, and returns
    /// the one-time Recovery Passkey string so the user can store it in Apple Passwords / 1Password.
    pub fn generate_and_store_recovery_passkey(&mut self) -> Result<Zeroizing<String>, String> {
        let (passkey, wrap) = self
            .vault_session
            .generate_recovery_passkey_wrap(Instant::now())
            .map_err(|e| format!("failed to generate recovery passkey: {e}"))?;
        let json = serde_json::to_vec(&wrap)
            .map_err(|e| format!("failed to serialize recovery wrap: {e}"))?;
        self.vault
            .set_meta("recovery_passkey_wrap", &json)
            .map_err(|e| format!("failed to persist recovery passkey wrap: {e}"))?;
        self.toast_message = Some("Recovery Passkey generated".to_string());
        Ok(passkey)
    }

    /// Unlocks the Vault using either a `glaze-pk-…` Recovery Passkey (auto-detected) or the
    /// user's Master Passphrase, returning a zeroizing copy of the 32-byte `MasterKey`.
    pub fn unlock_vault_with_secret_input(
        &mut self,
        input: &str,
        params: Argon2Params,
    ) -> Result<Zeroizing<[u8; 32]>, String> {
        if is_recovery_passkey(input) {
            return self.unlock_vault_with_recovery_passkey(input);
        }
        self.unlock_vault_returning_key(input.as_bytes(), params)
    }

    /// Unlocks the Vault directly using an offline `glaze-pk-…` Recovery Passkey.
    pub fn unlock_vault_with_recovery_passkey(
        &mut self,
        passkey: &str,
    ) -> Result<Zeroizing<[u8; 32]>, String> {
        let wrap_bytes = self
            .vault
            .get_meta("recovery_passkey_wrap")
            .map_err(|e| format!("vault get_meta recovery_passkey_wrap failed: {e}"))?
            .ok_or_else(|| {
                "No Recovery Passkey has been generated for this Vault yet".to_string()
            })?;
        let wrap: RecoveryPasskeyWrap = serde_json::from_slice(&wrap_bytes)
            .map_err(|e| format!("corrupt recovery passkey wrap: {e}"))?;
        let key = unwrap_master_key_with_passkey(&wrap, passkey)
            .map_err(|_| "Invalid Recovery Passkey".to_string())?;

        let canary_json = self
            .vault
            .get_meta("canary")
            .map_err(|e| format!("vault get_meta canary failed: {e}"))?
            .ok_or_else(|| "Vault has not been initialized yet".to_string())?;
        let canary: Canary = serde_json::from_slice(&canary_json)
            .map_err(|e| format!("corrupt vault canary: {e}"))?;
        verify_canary(&key, &canary).map_err(|_| "Invalid Recovery Passkey".to_string())?;

        let exported = Zeroizing::new(*key.as_bytes());
        self.vault_session.unlock(key, Instant::now());
        self.clear_vault_reveal_state();
        self.toast_message = Some("Vault unlocked via Recovery Passkey".to_string());
        self.refresh_visible_clips()?;
        Ok(exported)
    }

    /// Unlocks an already-initialized Vault directly using a 32-byte Keychain-sealed master key.
    pub fn unlock_vault_with_raw_key(&mut self, raw: Zeroizing<[u8; 32]>) -> Result<(), String> {
        let canary_json = self
            .vault
            .get_meta("canary")
            .map_err(|e| format!("vault get_meta canary failed: {e}"))?
            .ok_or_else(|| "Vault has not been initialized yet".to_string())?;
        let canary: Canary = serde_json::from_slice(&canary_json)
            .map_err(|e| format!("corrupt vault canary: {e}"))?;
        let key = MasterKey::from_bytes(*raw);
        verify_canary(&key, &canary)
            .map_err(|_| "Stored Keychain key did not match".to_string())?;
        self.vault_session.unlock(key, Instant::now());
        self.clear_vault_reveal_state();
        self.toast_message = Some("Vault unlocked".to_string());
        self.refresh_visible_clips()?;
        Ok(())
    }

    /// Decrypts `self.vault_items[idx]`, copies its secret text to the system clipboard with
    /// self-record suppression, and schedules the 20-second Vault clipboard auto-clear.
    pub fn copy_vault_item_by_index(
        &mut self,
        idx: usize,
        backend: &dyn ClipboardBackend,
    ) -> Result<bool, String> {
        let Some(rec) = self.vault_items.get(idx).cloned() else {
            return Ok(false);
        };
        if rec.nonce.len() != 24 {
            return Err("corrupt vault item nonce".to_string());
        }
        let mut nonce = [0u8; 24];
        nonce.copy_from_slice(&rec.nonce);
        let kind = match rec.kind.as_str() {
            "login" => VaultItemKind::Login,
            "api_key" => VaultItemKind::ApiKey,
            _ => VaultItemKind::SecureNote,
        };
        let enc = EncryptedVaultRecord {
            meta: VaultItemMeta {
                id: rec.id.clone(),
                kind,
                created_at: rec.created_at,
            },
            nonce,
            ciphertext: rec.encrypted_payload,
        };
        let payload = self
            .vault_session
            .decrypt_item(Instant::now(), &enc)
            .map_err(|e| format!("vault decrypt failed: {e}"))?;
        let secret = match &payload {
            VaultItemPayload::Login { password, .. } => password,
            VaultItemPayload::ApiKey { key, .. } => key,
            VaultItemPayload::SecureNote { body } => body,
        };
        let hash = sha256_hex(secret.as_bytes());
        self.policy.self_record.mark_self_write(Some(hash));
        backend
            .write_payload(Some(secret.as_str()), None, None, None, &[], true, true)
            .map_err(|e| format!("clipboard write failed: {e}"))?;
        self.schedule_vault_clipboard_clear(secret.as_str());
        self.toast_message = Some("Copied secret (clears in 20s)".to_string());
        Ok(true)
    }

    pub fn lock_vault(&mut self) {
        self.vault_session.lock_now();
        self.clear_vault_reveal_state();
        self.toast_message = Some("Vault locked".to_string());
    }

    /// Updates and persists the "Mask Vault secrets by default" setting (ADR-041).
    pub fn set_mask_vault_secrets(&mut self, mask: bool) {
        self.settings.mask_vault_secrets = mask;
        self.vault_reveal_all = !mask;
        self.vault_toggled_ids.clear();
        if mask {
            self.vault_preview_cache.clear();
        }
        let _ = self.save_settings();
    }

    /// Returns `true` when the given Vault item's Smart Safe Preview should be shown (ADR-041).
    ///
    /// Uses XOR semantics (`vault_reveal_all ^ vault_toggled_ids.contains(id)`) so the per-card
    /// Eye icon can flip any single card regardless of whether the default is Masked or Unmasked.
    pub fn is_vault_item_revealed(&self, item_id: &str) -> bool {
        self.vault_session.is_unlocked()
            && (self.vault_reveal_all ^ self.vault_toggled_ids.contains(item_id))
    }

    /// Toggles the session-wide Reveal / Mask state for the unlocked Vault tab.
    pub fn toggle_vault_reveal_all(&mut self) -> bool {
        if self.vault_session.is_locked() {
            return false;
        }
        self.vault_reveal_all = !self.vault_reveal_all;
        self.vault_toggled_ids.clear();
        if !self.vault_reveal_all {
            self.vault_preview_cache.clear();
        }
        self.vault_reveal_all
    }

    /// Toggles reveal state for a single Vault card via its Eye icon (XOR override).
    pub fn toggle_vault_item_reveal(&mut self, item_id: &str) -> bool {
        if self.vault_session.is_locked() {
            return false;
        }
        if !self.vault_toggled_ids.remove(item_id) {
            self.vault_toggled_ids.insert(item_id.to_string());
        }
        let revealed = self.is_vault_item_revealed(item_id);
        if !revealed {
            self.vault_preview_cache.remove(item_id);
        }
        revealed
    }

    /// Resets transient reveal overrides and zeroizes all RAM-cached decrypted previews.
    /// Called on Vault lock, Vault idle expiration, and dock hide.
    pub fn clear_vault_reveal_state(&mut self) {
        self.vault_reveal_all = !self.settings.mask_vault_secrets;
        self.vault_toggled_ids.clear();
        self.vault_preview_cache.clear();
    }

    /// Returns the already-decrypted RAM-only safe preview for `item_id` if revealed and cached.
    pub fn cached_vault_preview(&self, item_id: &str) -> Option<&str> {
        if !self.is_vault_item_revealed(item_id) {
            return None;
        }
        self.vault_preview_cache.get(item_id).map(|v| v.as_str())
    }

    /// Returns a bounded Smart Safe Preview (`<= 2` lines, `<= 36` chars) for an unlocked and
    /// currently revealed Vault item, decrypting on demand into a RAM-only `Zeroizing<String>`.
    /// Never logs or persists decrypted text to disk.
    pub fn vault_item_safe_preview(&mut self, idx: usize) -> Option<String> {
        if self.vault_session.is_locked() {
            return None;
        }
        let rec = self.vault_items.get(idx)?.clone();
        if !self.is_vault_item_revealed(&rec.id) {
            return None;
        }
        if let Some(cached) = self.vault_preview_cache.get(&rec.id) {
            return Some(cached.as_str().to_string());
        }
        if rec.nonce.len() != 24 {
            return None;
        }
        let mut nonce = [0u8; 24];
        nonce.copy_from_slice(&rec.nonce);
        let kind = match rec.kind.as_str() {
            "login" => VaultItemKind::Login,
            "api_key" => VaultItemKind::ApiKey,
            _ => VaultItemKind::SecureNote,
        };
        let enc = EncryptedVaultRecord {
            meta: VaultItemMeta {
                id: rec.id.clone(),
                kind,
                created_at: rec.created_at,
            },
            nonce,
            ciphertext: rec.encrypted_payload,
        };
        let payload = self.vault_session.decrypt_item(Instant::now(), &enc).ok()?;
        let preview = match &payload {
            VaultItemPayload::Login {
                username, password, ..
            } => {
                if username.trim().is_empty() {
                    format_safe_vault_preview(password.as_str())
                } else {
                    let combined =
                        Zeroizing::new(format!("{}\n{}", username.trim(), password.as_str()));
                    format_safe_vault_preview(combined.as_str())
                }
            }
            VaultItemPayload::ApiKey { key, .. } => format_safe_vault_preview(key.as_str()),
            VaultItemPayload::SecureNote { body } => format_safe_vault_preview(body.as_str()),
        };
        let out = preview.clone();
        self.vault_preview_cache
            .insert(rec.id, Zeroizing::new(preview));
        Some(out)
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

    /// Encrypts the clip at `idx` as a [`VaultItemPayload::SecureNote`] and stores it in `vault.db`.
    /// If the Vault is currently locked, sets a helpful toast and returns `Ok(None)`.
    pub fn save_clip_to_vault(&mut self, idx: usize) -> Result<Option<String>, String> {
        if self.active_tab == ActiveTab::Vault {
            return Ok(None);
        }
        let Some(clip) = self.visible_clips.get(idx).cloned() else {
            return Ok(None);
        };
        let Some(text) = clip.clip.text_content else {
            return Ok(None);
        };
        if self.vault_session.is_locked() {
            self.toast_message = Some("Unlock Vault first to save secret".to_string());
            return Ok(None);
        }

        let id = self.next_id("vault");
        let now_ms = Self::now_ms();
        let meta = VaultItemMeta {
            id: id.clone(),
            kind: VaultItemKind::SecureNote,
            created_at: now_ms,
        };
        let payload = VaultItemPayload::SecureNote {
            body: Zeroizing::new(text),
        };
        let encrypted = self
            .vault_session
            .encrypt_item(Instant::now(), &meta, &payload)
            .map_err(|e| format!("vault encrypt failed: {e}"))?;
        let label = clip
            .title
            .filter(|t| !t.trim().is_empty())
            .or_else(|| clip.clip.source_app.clone())
            .unwrap_or_else(|| "Secure Note".to_string());

        self.vault
            .upsert_item(&VaultItemRecord {
                id: id.clone(),
                kind: "secure_note".to_string(),
                label,
                encrypted_payload: encrypted.ciphertext,
                nonce: encrypted.nonce.to_vec(),
                created_at: now_ms,
                updated_at: now_ms,
                last_used_at: None,
            })
            .map_err(|e| format!("vault upsert failed: {e}"))?;
        self.toast_message = Some("Saved clip to encrypted Vault".to_string());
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
        if self.vault_session.is_locked()
            && (!self.vault_preview_cache.is_empty() || !self.vault_toggled_ids.is_empty())
        {
            self.clear_vault_reveal_state();
        }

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
            self.detail_clip_id = None;
            self.edit_clip_id = None;
        }
    }

    /// Esc cascade: close Edit -> close Detail -> close Quick Look -> clear search query -> collapse search -> hide panel.
    pub fn handle_escape(&mut self) -> Result<(), String> {
        if self.edit_clip_id.is_some() {
            self.edit_clip_id = None;
        } else if self.detail_clip_id.is_some() {
            self.detail_clip_id = None;
        } else if self.quick_look_open {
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

    /// Resolves the active [`ThemePalette`] from user settings, panel edge, and OS state.
    pub fn palette(&self, system_dark: bool) -> ThemePalette {
        ThemePalette::resolve_for_edge(
            self.settings.theme,
            self.settings.color_mode,
            self.settings.accent,
            system_dark,
            self.reduce_transparency,
            self.settings.panel_edge,
            self.settings.frame_mode,
        )
    }

    pub fn set_theme(&mut self, theme: GlazeTheme) {
        self.settings.theme = theme;
        match theme {
            GlazeTheme::Pill => {
                self.settings.frame_mode = PanelFrameMode::FloatingDeck;
            }
            GlazeTheme::LiquidGlaze
            | GlazeTheme::ObsidianCeramic
            | GlazeTheme::AlabasterStudio
            | GlazeTheme::TokyoDusk => {
                self.settings.frame_mode = PanelFrameMode::FlushDocked;
            }
        }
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

    pub fn set_always_show_shortcuts(&mut self, val: bool) {
        self.settings.always_show_shortcuts = val;
        let _ = self.save_settings();
    }

    pub fn set_fetch_link_previews(&mut self, val: bool) {
        self.settings.fetch_link_previews = val;
        let _ = self.save_settings();
    }

    pub fn set_allow_local_control(&mut self, val: bool) {
        self.settings.allow_local_control = val;
        let _ = self.save_settings();
    }

    pub fn set_haptics_enabled(&mut self, val: bool) {
        self.settings.haptics_enabled = val;
        let _ = self.save_settings();
    }

    pub fn set_windows_hotkey(&mut self, hotkey: crate::settings::WindowsHotkey) {
        self.settings.windows_hotkey = hotkey;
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
            self.mark_sync_dirty();
            self.refresh_visible_clips()?;
        }
        Ok(deleted)
    }

    // -------------------------------------------------------------------------
    // v0.4 Pinboard Management, Detail/Inline Edit, Paste Queue, Link Previews
    // -------------------------------------------------------------------------

    /// Renames an active collection (pinboard) and refreshes visible tabs.
    pub fn rename_collection(&mut self, id: &str, new_name: &str) -> Result<bool, String> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let Some(existing) = self
            .collections
            .iter()
            .find(|c| c.collection.id == id)
            .map(|c| c.collection.clone())
        else {
            return Ok(false);
        };
        let updated = self
            .history
            .update_collection(
                id,
                trimmed,
                existing.color_hex.as_deref(),
                existing.icon.as_deref(),
                existing.sort_order,
                Self::now_ms(),
                &self.device_id,
            )
            .map_err(|e| format!("update_collection failed: {e}"))?;
        if updated {
            self.toast_message = Some(format!("Renamed pinboard to {trimmed}"));
            self.refresh_visible_clips()?;
        }
        Ok(updated)
    }

    /// Updates a pinboard's accent color hex and/or icon (passing `None` preserves existing value).
    pub fn set_collection_style(
        &mut self,
        id: &str,
        color_hex: Option<&str>,
        icon: Option<&str>,
    ) -> Result<bool, String> {
        let Some(existing) = self
            .collections
            .iter()
            .find(|c| c.collection.id == id)
            .map(|c| c.collection.clone())
        else {
            return Ok(false);
        };
        let next_color = color_hex.or(existing.color_hex.as_deref());
        let next_icon = icon.or(existing.icon.as_deref());
        let updated = self
            .history
            .update_collection(
                id,
                &existing.name,
                next_color,
                next_icon,
                existing.sort_order,
                Self::now_ms(),
                &self.device_id,
            )
            .map_err(|e| format!("update_collection failed: {e}"))?;
        if updated {
            self.refresh_visible_clips()?;
        }
        Ok(updated)
    }

    /// Moves a pinboard by `delta` positions (e.g. `-1` left/up, `+1` right/down), cleanly swapping
    /// `sort_order` with its neighbor and persisting normalized order.
    pub fn reorder_collection(&mut self, id: &str, delta: i32) -> Result<bool, String> {
        if delta == 0 || self.collections.len() < 2 {
            return Ok(false);
        }
        let Some(idx) = self.collections.iter().position(|c| c.collection.id == id) else {
            return Ok(false);
        };
        let max_idx = (self.collections.len() - 1) as isize;
        let target_idx = (idx as isize + delta as isize).clamp(0, max_idx) as usize;
        if target_idx == idx {
            return Ok(false);
        }

        let mut reordered = self.collections.clone();
        let moved = reordered.remove(idx);
        reordered.insert(target_idx, moved);

        let now_ms = Self::now_ms();
        let mut changed = false;
        for (new_sort, item) in reordered.iter().enumerate() {
            let sort_i32 = new_sort as i32;
            if item.collection.sort_order != sort_i32 {
                let ok = self
                    .history
                    .update_collection(
                        &item.collection.id,
                        &item.collection.name,
                        item.collection.color_hex.as_deref(),
                        item.collection.icon.as_deref(),
                        sort_i32,
                        now_ms,
                        &self.device_id,
                    )
                    .map_err(|e| format!("reorder_collection update failed: {e}"))?;
                changed |= ok;
            }
        }
        if changed {
            self.refresh_visible_clips()?;
        }
        Ok(changed)
    }

    /// Opens the Detail Inspector (`⌘I`) for the clip at `idx`.
    pub fn open_detail_by_index(&mut self, idx: usize) -> Option<String> {
        if self.active_tab == ActiveTab::Vault {
            return None;
        }
        let clip_id = self.visible_clips.get(idx)?.clip.id.clone();
        self.selected_index = idx;
        self.detail_clip_id = Some(clip_id.clone());
        self.edit_clip_id = None;
        Some(clip_id)
    }

    /// Opens the Quick Inline Text Editor (`⌘E`) for the text-editable clip at `idx`.
    pub fn open_edit_by_index(&mut self, idx: usize) -> Option<String> {
        if self.active_tab == ActiveTab::Vault {
            return None;
        }
        let clip = self.visible_clips.get(idx)?;
        clip.clip.text_content.as_ref()?;
        let clip_id = clip.clip.id.clone();
        self.selected_index = idx;
        self.edit_clip_id = Some(clip_id.clone());
        self.detail_clip_id = None;
        Some(clip_id)
    }

    /// Saves inline edited text for `clip_id`, recomputing preview + SHA-256 hash and updating FTS5.
    pub fn edit_clip_text(&mut self, clip_id: &str, new_text: &str) -> Result<bool, String> {
        let new_preview: String = new_text.chars().take(240).collect();
        let new_hash = sha256_hex(new_text.as_bytes());
        let updated = self
            .history
            .update_clip_content(
                clip_id,
                new_text,
                &new_preview,
                &new_hash,
                Self::now_ms(),
                &self.device_id,
            )
            .map_err(|e| format!("update_clip_content failed: {e}"))?;
        if updated {
            if self.edit_clip_id.as_deref() == Some(clip_id) {
                self.edit_clip_id = None;
            }
            self.toast_message = Some("Clip updated".to_string());
            self.mark_sync_dirty();
            self.refresh_visible_clips()?;
        }
        Ok(updated)
    }

    /// Toggles membership of the clip at `idx` in the Sequential Paste Queue (`⌘⇧Q`).
    ///
    /// Adds the clip to the end of `paste_queue` and returns its 1-based queue position (`Some(pos)`),
    /// or removes it if already queued and returns `None`.
    pub fn toggle_queue_clip_by_index(&mut self, idx: usize) -> Option<usize> {
        if self.active_tab == ActiveTab::Vault {
            return None;
        }
        let clip_id = self.visible_clips.get(idx)?.clip.id.clone();
        if let Some(pos) = self.paste_queue.iter().position(|id| id == &clip_id) {
            self.paste_queue.remove(pos);
            self.toast_message = Some("Removed from Paste Queue".to_string());
            None
        } else {
            self.paste_queue.push(clip_id);
            let one_based = self.paste_queue.len();
            self.toast_message = Some(format!("Queued Q{one_based}"));
            Some(one_based)
        }
    }

    /// Returns the 1-based position of `clip_id` in `paste_queue` for `Q1`, `Q2`, `Q3` card badges.
    pub fn queue_position(&self, clip_id: &str) -> Option<usize> {
        self.paste_queue
            .iter()
            .position(|id| id == clip_id)
            .map(|idx| idx + 1)
    }

    /// Pops the front clip ID from `paste_queue`, writes it to the clipboard with `SelfRecordGuard`,
    /// and auto-pastes it when accessibility/direct-paste is available.
    pub fn paste_next_in_queue(
        &mut self,
        shift_held: bool,
        backend: &dyn ClipboardBackend,
    ) -> Result<Option<PasteOutcome>, String> {
        while !self.paste_queue.is_empty() {
            let next_id = self.paste_queue.remove(0);
            let Some(clip) = self
                .history
                .get_clip(&next_id, false)
                .map_err(|e| format!("get_clip failed: {e}"))?
            else {
                continue;
            };

            let plain_text = resolve_plain_text(self.always_plain_text, shift_held);
            self.write_clip_to_clipboard(&clip, plain_text, backend)?;

            if backend.can_direct_paste() {
                backend
                    .send_paste_shortcut()
                    .map_err(|e| format!("direct paste failed: {e}"))?;
                self.toast_message = Some(if self.paste_queue.is_empty() {
                    "Paste Queue complete".to_string()
                } else {
                    format!("Pasted ({} left in queue)", self.paste_queue.len())
                });
                if self.should_hide_after_paste() {
                    self.panel_visible = false;
                }
                return Ok(Some(PasteOutcome::DirectPasted {
                    clip_id: clip.clip.id,
                    plain_text,
                }));
            } else {
                self.toast_message =
                    Some("Copied! Grant Accessibility for Direct Paste".to_string());
                if self.should_hide_after_paste() {
                    self.panel_visible = false;
                }
                return Ok(Some(PasteOutcome::CopiedOnly {
                    clip_id: clip.clip.id,
                    plain_text,
                }));
            }
        }
        Ok(None)
    }

    /// Clears all queued clip IDs from the Sequential Paste Queue.
    pub fn clear_paste_queue(&mut self) {
        self.paste_queue.clear();
        self.toast_message = Some("Paste Queue cleared".to_string());
    }

    /// Drains all queued background link-preview fetch jobs for handoff to `LinkPreviewFetcher`.
    pub fn drain_pending_link_jobs(&mut self) -> Vec<LinkFetchJob> {
        std::mem::take(&mut self.pending_link_jobs)
    }

    /// Persists completed link-preview metadata (`link_title`, `link_description`, OG thumbnail,
    /// and favicon path) to `history.db` and refreshes `visible_clips`.
    pub fn apply_link_preview_result(&mut self, res: LinkFetchResult) -> Result<bool, String> {
        let updated = self
            .history
            .update_clip_link_metadata(
                &res.clip_id,
                res.title.as_deref(),
                res.description.as_deref(),
                res.og_thumb_path.as_deref(),
                res.favicon_path.as_deref(),
            )
            .map_err(|e| format!("update_clip_link_metadata failed: {e}"))?;
        if updated {
            self.refresh_visible_clips()?;
        }
        Ok(updated)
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

    /// Lazily generates and returns the active LAN/Tailscale pairing offer for `port`.
    pub fn ensure_pairing_offer(&mut self, port: u16) -> &PairingOffer {
        if self.active_pairing_offer.is_none() {
            let local_eps = detect_local_ipv4s();
            let mut addrs: Vec<SocketAddr> = local_eps
                .tailscale
                .into_iter()
                .chain(local_eps.lan)
                .map(|ip| SocketAddr::new(IpAddr::V4(ip), port))
                .collect();
            if addrs.is_empty() {
                addrs.push(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
            }
            let offer = PairingOffer::create(&self.device_identity, addrs)
                .expect("PairingOffer::create with valid DeviceIdentity should succeed");
            self.active_pairing_offer = Some(offer);
        }
        self.active_pairing_offer
            .as_ref()
            .expect("active_pairing_offer initialized")
    }

    /// Updates and persists the Zero-Config Tailscale Auto-Sync setting (ADR-042).
    pub fn set_tailscale_auto_sync(&mut self, enabled: bool) {
        self.settings.tailscale_auto_sync = enabled;
        let _ = self.save_settings();
    }

    /// Updates and persists the Universal Clipboard (auto-copy incoming synced clips) setting (ADR-042).
    pub fn set_universal_clipboard(&mut self, enabled: bool) {
        self.settings.universal_clipboard = enabled;
        let _ = self.save_settings();
    }

    /// Bumps the local sync mutation counter so the background `SyncEngine` pushes immediately.
    pub fn mark_sync_dirty(&mut self) {
        self.sync_dirty_gen = self.sync_dirty_gen.wrapping_add(1);
    }

    /// Applies an incoming remote sync batch from a Tailscale/LAN peer into `history.db`,
    /// updates `sync_peers`, refreshes the visible strip, and—when Universal Clipboard is ON—
    /// writes a freshly synced remote clip directly to the OS clipboard with `SelfRecordGuard`
    /// armed so zero echo loop occurs (ADR-042).
    ///
    /// Returns `Ok(Some((origin_os, applied_clips)))` when at least one change was applied.
    pub fn apply_remote_sync_batch(
        &mut self,
        changes: &SyncChanges,
        peer: Option<&SyncPeer>,
        backend: Option<&dyn ClipboardBackend>,
    ) -> Result<Option<(ClipOriginOs, usize)>, String> {
        if let Some(p) = peer {
            let _ = self.history.upsert_sync_peer(p);
        }
        let stats = self
            .history
            .apply_remote_changes(changes)
            .map_err(|e| format!("apply_remote_changes failed: {e}"))?;

        let total_applied =
            stats.clips_applied + stats.collections_applied + stats.collection_items_applied;
        if total_applied == 0 {
            return Ok(None);
        }

        let now_ms = Self::now_ms();
        // Identify the newest active incoming remote clip from this batch (fresh within 2 minutes)
        let freshest_remote: Option<StoredClip> = changes
            .clips
            .iter()
            .filter(|c| {
                c.deleted_at.is_none()
                    && c.device_id != self.device_id
                    && c.clip.updated_at_ms >= now_ms - 120_000
            })
            .max_by_key(|c| c.clip.updated_at_ms)
            .cloned();

        // Queue link previews for newly synced public HTTPS links when enabled
        if self.settings.fetch_link_previews {
            for remote in &changes.clips {
                if remote.deleted_at.is_none()
                    && remote.clip.kind == ClipKind::Link
                    && remote.thumb_path.is_none()
                {
                    if let Some(ref raw_url) = remote.clip.text_content {
                        let trimmed = raw_url.trim();
                        if is_safe_public_preview_url(trimmed)
                            && !self
                                .pending_link_jobs
                                .iter()
                                .any(|j| j.clip_id == remote.clip.id)
                        {
                            self.pending_link_jobs.push(LinkFetchJob {
                                clip_id: remote.clip.id.clone(),
                                content_hash: remote.clip.content_hash.clone(),
                                url: trimmed.to_string(),
                            });
                        }
                    }
                }
            }
        }

        self.refresh_visible_clips()?;

        let origin = freshest_remote
            .as_ref()
            .map(|c| clip_origin_os(&c.device_id, &self.device_id).0)
            .or_else(|| peer.map(|p| clip_origin_os(&p.device_id, &self.device_id).0))
            .unwrap_or_else(ClipOriginOs::current);

        // Universal Clipboard (ADR-042): write freshest incoming remote clip to OS clipboard
        // ONLY if it's at least as new as the top clip in visible history.
        if self.settings.universal_clipboard {
            if let (Some(fresh), Some(cb)) = (freshest_remote.as_ref(), backend) {
                let top_ts = self
                    .visible_clips
                    .first()
                    .map(|c| c.clip.updated_at_ms)
                    .unwrap_or(0);
                if fresh.clip.updated_at_ms >= top_ts {
                    let _ = self.write_clip_to_clipboard(fresh, false, cb);
                }
            }
        }

        if stats.clips_applied > 0 {
            self.toast_message = Some(format!("Synced from {}", origin.label()));
        }

        Ok(Some((origin, stats.clips_applied)))
    }
}

const DEVICE_ID_KV_KEY: &str = "local_device_id";
const DEVICE_SECRET_KV_KEY: &str = "local_device_secret";

/// Loads or creates a persistent OS-prefixed `device_id` (`macos-<hex>` / `windows-<hex>`)
/// and static X25519 `DeviceIdentity` stored in `history.db`'s local `settings_kv` table.
fn load_or_create_persistent_identity(
    history: &HistoryStore,
) -> Result<(String, DeviceIdentity), String> {
    let os_prefix = if cfg!(windows) { "windows" } else { "macos" };
    if let (Ok(Some(saved_id)), Ok(Some(saved_sec))) = (
        history.get_setting(DEVICE_ID_KV_KEY),
        history.get_setting(DEVICE_SECRET_KV_KEY),
    ) {
        if saved_id.starts_with(os_prefix) {
            if let Ok(sec_bytes) = DeviceIdentity::parse_secret_key_b64u(&saved_sec) {
                let identity = DeviceIdentity::from_secret_bytes(&saved_id, *sec_bytes);
                return Ok((saved_id, identity));
            }
        }
    }

    let fresh_tmp = DeviceIdentity::generate("init")
        .map_err(|e| format!("failed to generate device identity: {e}"))?;
    let pk = fresh_tmp.public_key_bytes();
    let mut suffix = String::with_capacity(16);
    for byte in &pk[..8] {
        suffix.push_str(&format!("{byte:02x}"));
    }
    let device_id = format!("{os_prefix}-{suffix}");
    let secret_b64 = fresh_tmp.secret_key_b64u();
    let secret_bytes = DeviceIdentity::parse_secret_key_b64u(&secret_b64)
        .map_err(|e| format!("failed to parse fresh secret: {e}"))?;
    let identity = DeviceIdentity::from_secret_bytes(&device_id, *secret_bytes);

    let _ = history.set_setting(DEVICE_ID_KV_KEY, &device_id);
    let _ = history.set_setting(DEVICE_SECRET_KV_KEY, &secret_b64);

    Ok((device_id, identity))
}

/// Formats a decrypted Vault secret into a Smart Safe Preview (ADR-041):
/// at most 2 non-empty lines and at most 36 characters total, truncated cleanly with `…`.
pub fn format_safe_vault_preview(raw: &str) -> String {
    const MAX_LINES: usize = 2;
    const MAX_CHARS: usize = 36;

    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let non_empty: Vec<&str> = normalized
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if non_empty.is_empty() {
        return String::new();
    }

    let mut out = String::new();
    let mut used_chars = 0usize;
    let mut truncated = non_empty.len() > MAX_LINES;

    for (line_idx, line) in non_empty.iter().take(MAX_LINES).enumerate() {
        if line_idx > 0 {
            if used_chars >= MAX_CHARS {
                truncated = true;
                break;
            }
            out.push('\n');
        }
        for ch in line.chars() {
            if used_chars >= MAX_CHARS {
                truncated = true;
                break;
            }
            out.push(ch);
            used_chars += 1;
        }
    }

    if truncated {
        out.push('…');
    }
    out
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
    fn local_control_pins_and_copies_only_when_allowed() {
        let dir = temp_dir("local_control");
        let mut ctrl = AppController::open(&dir).unwrap();
        let backend = MockClipboardBackend::new();
        let payload = RawClipboardPayload {
            plain_text: Some("from another app".to_string()),
            ..RawClipboardPayload::default()
        };
        ctrl.ingest_clipboard_payload(&payload, Instant::now())
            .unwrap();
        let id = ctrl.visible_clips[0].clip.id.clone();
        let pin = ControlAction::Pin {
            id: id.clone(),
            pinned: true,
        };

        assert_eq!(ctrl.apply_control_action(&pin, &backend), Err("off"));
        ctrl.set_allow_local_control(true);
        assert_eq!(ctrl.apply_control_action(&pin, &backend), Ok(()));
        assert!(ctrl.visible_clips[0].clip.pinned);
        assert_eq!(
            ctrl.apply_control_action(&ControlAction::Copy { id }, &backend),
            Ok(())
        );
        assert_eq!(
            backend.read_current().and_then(|p| p.plain_text).as_deref(),
            Some("from another app")
        );
        let gone = ControlAction::Copy {
            id: "nope".to_string(),
        };
        assert_eq!(ctrl.apply_control_action(&gone, &backend), Err("not_found"));
        let _ = std::fs::remove_dir_all(dir);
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

    #[test]
    fn v03_pastepal_flow_tabs_transforms_vault_and_pill_geometry() {
        use glaze_core::theme::CornerMask;

        let dir = temp_dir("v03_flow");
        let mut ctrl = AppController::open(&dir).unwrap();

        // Default Glass theme docks flush with directional rounding across all 4 edges
        assert_eq!(ctrl.settings.theme, GlazeTheme::LiquidGlaze);
        assert_eq!(ctrl.settings.frame_mode, PanelFrameMode::FlushDocked);
        for &edge in PanelEdge::all() {
            ctrl.set_panel_edge(edge);
            let pal = ctrl.palette(true);
            assert_eq!(pal.dock_margin, 0.0);
            assert_eq!(pal.panel_radius, 16.0);
            assert_eq!(pal.corner_mask, edge.docked_corners());
        }

        // Switching to Pill floats 12pt with all 4 corners rounded; switching back to Glass snaps FlushDocked
        ctrl.set_panel_edge(PanelEdge::Bottom);
        ctrl.set_theme(GlazeTheme::Pill);
        assert_eq!(ctrl.settings.frame_mode, PanelFrameMode::FloatingDeck);
        let pill_pal = ctrl.palette(true);
        assert_eq!(pill_pal.dock_margin, 12.0);
        assert_eq!(pill_pal.panel_radius, 18.0);
        assert_eq!(pill_pal.corner_mask, CornerMask::all());

        ctrl.set_theme(GlazeTheme::LiquidGlaze);
        assert_eq!(ctrl.settings.frame_mode, PanelFrameMode::FlushDocked);
        let glass_pal = ctrl.palette(true);
        assert_eq!(glass_pal.dock_margin, 0.0);
        assert_eq!(glass_pal.corner_mask, PanelEdge::Bottom.docked_corners());

        // Ingest 3 clips (ensure deterministic ordering by stepping timestamps via separate ingests)
        let now = Instant::now();
        for text in [
            "  first clip  ",
            "https://glazeclip.app/?utm_source=x&ok=1",
            "newest clip",
        ] {
            let payload = RawClipboardPayload {
                plain_text: Some(text.to_string()),
                source_app: Some("Notes".to_string()),
                ..RawClipboardPayload::default()
            };
            ctrl.ingest_clipboard_payload(&payload, now).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(ctrl.visible_clips.len(), 3);
        assert_eq!(
            ctrl.visible_clips[0].clip.text_content.as_deref(),
            Some("newest clip")
        );

        // select_first
        ctrl.select_next();
        assert_eq!(ctrl.selected_index, 1);
        ctrl.select_first();
        assert_eq!(ctrl.selected_index, 0);

        // copy_clip_by_index: does NOT send Cmd+V or close panel
        let backend = MockClipboardBackend::new();
        ctrl.panel_visible = true;
        let copied = ctrl.copy_clip_by_index(2, false, &backend).unwrap();
        assert!(matches!(
            copied,
            PasteOutcome::CopiedOnly {
                plain_text: false,
                ..
            }
        ));
        assert_eq!(ctrl.toast_message.as_deref(), Some("Copied"));
        assert_eq!(backend.paste_count(), 0);
        assert!(ctrl.panel_visible);

        let copied_plain = ctrl.copy_clip_by_index(1, true, &backend).unwrap();
        assert!(matches!(
            copied_plain,
            PasteOutcome::CopiedOnly {
                plain_text: true,
                ..
            }
        ));
        assert_eq!(ctrl.toast_message.as_deref(), Some("Copied as Plain Text"));
        assert_eq!(backend.paste_count(), 0);
        assert!(ctrl.panel_visible);

        // paste_clip_by_index: instant newest-order paste (⌘1..⌘9)
        let pasted = ctrl.paste_clip_by_index(0, false, &backend).unwrap();
        assert!(matches!(
            pasted,
            PasteOutcome::DirectPasted {
                plain_text: false,
                ..
            }
        ));
        assert_eq!(ctrl.selected_index, 0);
        assert_eq!(backend.paste_count(), 1);
        assert!(!ctrl.panel_visible);
        assert_eq!(
            ctrl.paste_clip_by_index(99, false, &backend).unwrap(),
            PasteOutcome::NothingSelected
        );

        // apply_transform_by_index
        let trimmed = ctrl
            .apply_transform_by_index(2, TextTransform::TrimWhitespace, &backend)
            .unwrap();
        assert_eq!(trimmed.as_deref(), Some("first clip"));
        assert_eq!(
            ctrl.visible_clips[2].clip.text_content.as_deref(),
            Some("first clip")
        );
        let upper = ctrl
            .apply_transform_by_index(0, TextTransform::Uppercase, &backend)
            .unwrap();
        assert_eq!(upper.as_deref(), Some("NEWEST CLIP"));
        assert_eq!(
            ctrl.visible_clips[0].clip.text_content.as_deref(),
            Some("NEWEST CLIP")
        );

        // toggle_pin_by_index & add_clip_by_index_to_collection
        assert!(ctrl.toggle_pin_by_index(0).unwrap());
        assert!(ctrl.visible_clips[0].clip.pinned);
        let col_id = ctrl.create_collection("Design", Some("#06B6D4")).unwrap();
        assert!(ctrl.add_clip_by_index_to_collection(0, &col_id).unwrap());

        // cycle_tab_next & cycle_tab_prev
        assert_eq!(ctrl.active_tab, ActiveTab::History);
        ctrl.cycle_tab_next().unwrap();
        assert_eq!(ctrl.active_tab, ActiveTab::Favorites);
        ctrl.cycle_tab_next().unwrap();
        assert_eq!(ctrl.active_tab, ActiveTab::Collection(col_id.clone()));
        assert_eq!(ctrl.visible_clips.len(), 1);
        ctrl.cycle_tab_next().unwrap();
        assert_eq!(ctrl.active_tab, ActiveTab::Vault);
        ctrl.cycle_tab_next().unwrap();
        assert_eq!(ctrl.active_tab, ActiveTab::History);

        ctrl.cycle_tab_prev().unwrap();
        assert_eq!(ctrl.active_tab, ActiveTab::Vault);
        ctrl.cycle_tab_prev().unwrap();
        assert_eq!(ctrl.active_tab, ActiveTab::Collection(col_id));
        ctrl.cycle_tab_prev().unwrap();
        assert_eq!(ctrl.active_tab, ActiveTab::Favorites);
        ctrl.cycle_tab_prev().unwrap();
        assert_eq!(ctrl.active_tab, ActiveTab::History);

        // save_clip_to_vault: locked toast first, then unlocked encryption
        let locked_res = ctrl.save_clip_to_vault(0).unwrap();
        assert!(locked_res.is_none());
        assert_eq!(
            ctrl.toast_message.as_deref(),
            Some("Unlock Vault first to save secret")
        );

        ctrl.unlock_vault(b"v03-pass", Argon2Params::fast_for_tests())
            .unwrap();
        let saved_id = ctrl.save_clip_to_vault(0).unwrap();
        assert!(saved_id.is_some());
        assert_eq!(ctrl.vault.count_items().unwrap(), 1);

        // delete_clip_by_index
        let count_before = ctrl.visible_clips.len();
        assert!(ctrl.delete_clip_by_index(0).unwrap());
        assert_eq!(ctrl.visible_clips.len(), count_before - 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v04_pinboards_detail_edit_paste_queue_link_previews_and_settings() {
        let dir = temp_dir("v04_features");
        {
            let mut ctrl = AppController::open(&dir).unwrap();

            // 1. Settings setters + persistence
            assert!(!ctrl.settings.always_show_shortcuts);
            assert!(ctrl.settings.fetch_link_previews);
            assert!(ctrl.settings.haptics_enabled);
            ctrl.set_always_show_shortcuts(true);
            ctrl.set_haptics_enabled(false);

            // 2. Pinboard rename, style, and reorder
            let c1 = ctrl.create_collection("Alpha", Some("#06B6D4")).unwrap();
            let c2 = ctrl.create_collection("Beta", Some("#8B5CF6")).unwrap();
            let c3 = ctrl.create_collection("Gamma", Some("#10B981")).unwrap();
            assert!(ctrl.rename_collection(&c2, "Design Tokens").unwrap());
            assert_eq!(ctrl.collections[1].collection.name, "Design Tokens");
            assert!(ctrl
                .set_collection_style(&c2, Some("#F59E0B"), Some("sparkles"))
                .unwrap());
            assert_eq!(
                ctrl.collections[1].collection.color_hex.as_deref(),
                Some("#F59E0B")
            );
            assert_eq!(
                ctrl.collections[1].collection.icon.as_deref(),
                Some("sparkles")
            );
            // Move c3 left by 1 -> [c1, c3, c2]
            assert!(ctrl.reorder_collection(&c3, -1).unwrap());
            let ids: Vec<&str> = ctrl
                .collections
                .iter()
                .map(|c| c.collection.id.as_str())
                .collect();
            assert_eq!(ids, vec![c1.as_str(), c3.as_str(), c2.as_str()]);
            // Boundary no-op
            assert!(!ctrl.reorder_collection(&c1, -1).unwrap());

            // 3. Link preview queueing (safe HTTPS queued, localhost & auth-token rejected, toggle respected)
            let now = Instant::now();
            let safe_res = ctrl
                .ingest_clipboard_payload(
                    &RawClipboardPayload {
                        plain_text: Some("https://glazeclip.dev/prism".to_string()),
                        source_app: Some("Safari".to_string()),
                        ..RawClipboardPayload::default()
                    },
                    now,
                )
                .unwrap();
            let safe_id = match safe_res {
                IngestOutcome::Stored(id) => id,
                other => panic!("expected Stored, got {other:?}"),
            };
            std::thread::sleep(std::time::Duration::from_millis(2));
            ctrl.ingest_clipboard_payload(
                &RawClipboardPayload {
                    plain_text: Some("http://localhost:3000/secret".to_string()),
                    source_app: Some("Safari".to_string()),
                    ..RawClipboardPayload::default()
                },
                now,
            )
            .unwrap();
            let jobs = ctrl.drain_pending_link_jobs();
            assert_eq!(jobs.len(), 1);
            assert_eq!(jobs[0].clip_id, safe_id);
            assert_eq!(jobs[0].url, "https://glazeclip.dev/prism");
            assert!(ctrl.drain_pending_link_jobs().is_empty());

            // Apply link preview result
            assert!(ctrl
                .apply_link_preview_result(LinkFetchResult {
                    clip_id: safe_id.clone(),
                    title: Some("Kinetic Prism".to_string()),
                    description: Some("Fluid clipboard craft".to_string()),
                    og_thumb_path: Some("thumbs/prism_og.png".to_string()),
                    favicon_path: Some("thumbs/prism_fav.png".to_string()),
                })
                .unwrap());
            let enriched = ctrl.history.get_clip(&safe_id, false).unwrap().unwrap();
            assert_eq!(enriched.link_title.as_deref(), Some("Kinetic Prism"));
            assert_eq!(
                enriched.link_description.as_deref(),
                Some("Fluid clipboard craft")
            );
            assert_eq!(enriched.thumb_path.as_deref(), Some("thumbs/prism_og.png"));
            assert_eq!(
                enriched.favicon_path.as_deref(),
                Some("thumbs/prism_fav.png")
            );

            // Disabling fetch_link_previews prevents queueing new jobs
            ctrl.set_fetch_link_previews(false);
            std::thread::sleep(std::time::Duration::from_millis(2));
            ctrl.ingest_clipboard_payload(
                &RawClipboardPayload {
                    plain_text: Some("https://rust-lang.org/".to_string()),
                    source_app: Some("Safari".to_string()),
                    ..RawClipboardPayload::default()
                },
                now,
            )
            .unwrap();
            assert!(ctrl.drain_pending_link_jobs().is_empty());

            // 4. Detail Inspector (⌘I) & Quick Inline Edit (⌘E) + FTS5 re-indexing
            std::thread::sleep(std::time::Duration::from_millis(2));
            let text_res = ctrl
                .ingest_clipboard_payload(
                    &RawClipboardPayload {
                        plain_text: Some("initial draft xylophone".to_string()),
                        source_app: Some("Notes".to_string()),
                        ..RawClipboardPayload::default()
                    },
                    now,
                )
                .unwrap();
            let text_id = match text_res {
                IngestOutcome::Stored(id) => id,
                other => panic!("expected Stored, got {other:?}"),
            };
            assert_eq!(
                ctrl.open_detail_by_index(0).as_deref(),
                Some(text_id.as_str())
            );
            assert_eq!(ctrl.detail_clip_id.as_deref(), Some(text_id.as_str()));
            assert_eq!(
                ctrl.open_edit_by_index(0).as_deref(),
                Some(text_id.as_str())
            );
            assert!(ctrl.detail_clip_id.is_none());
            assert_eq!(ctrl.edit_clip_id.as_deref(), Some(text_id.as_str()));

            assert!(ctrl
                .edit_clip_text(&text_id, "polished prism sapphire")
                .unwrap());
            assert!(ctrl.edit_clip_id.is_none());
            assert_eq!(ctrl.toast_message.as_deref(), Some("Clip updated"));
            let hits_new = ctrl
                .history
                .search_clips("sapphire", &ClipFilter::default(), 10)
                .unwrap();
            assert_eq!(hits_new.len(), 1);
            assert_eq!(hits_new[0].clip.id, text_id);
            let hits_old = ctrl
                .history
                .search_clips("xylophone", &ClipFilter::default(), 10)
                .unwrap();
            assert!(hits_old.is_empty());

            // 5. Sequential Paste Queue (⌘⇧Q)
            let id_0 = ctrl.visible_clips[0].clip.id.clone();
            let id_1 = ctrl.visible_clips[1].clip.id.clone();
            assert_eq!(ctrl.toggle_queue_clip_by_index(1), Some(1));
            assert_eq!(ctrl.toggle_queue_clip_by_index(0), Some(2));
            assert_eq!(ctrl.queue_position(&id_1), Some(1));
            assert_eq!(ctrl.queue_position(&id_0), Some(2));
            // Toggling index 1 removes it and shifts index 0 up to Q1
            assert_eq!(ctrl.toggle_queue_clip_by_index(1), None);
            assert_eq!(ctrl.queue_position(&id_0), Some(1));
            assert_eq!(ctrl.toggle_queue_clip_by_index(1), Some(2));

            let backend = MockClipboardBackend::new();
            let first_paste = ctrl.paste_next_in_queue(false, &backend).unwrap().unwrap();
            assert!(matches!(
                first_paste,
                PasteOutcome::DirectPasted { ref clip_id, plain_text: false } if clip_id == &id_0
            ));
            let second_paste = ctrl.paste_next_in_queue(true, &backend).unwrap().unwrap();
            assert!(matches!(
                second_paste,
                PasteOutcome::DirectPasted { ref clip_id, plain_text: true } if clip_id == &id_1
            ));
            assert_eq!(ctrl.paste_next_in_queue(false, &backend).unwrap(), None);
            assert_eq!(backend.paste_count(), 2);

            ctrl.toggle_queue_clip_by_index(0);
            assert_eq!(ctrl.paste_queue.len(), 1);
            ctrl.clear_paste_queue();
            assert!(ctrl.paste_queue.is_empty());
        }

        // Verify v0.4 settings persisted across reopen
        let reopened = AppController::open(&dir).unwrap();
        assert!(reopened.settings.always_show_shortcuts);
        assert!(!reopened.settings.fetch_link_previews);
        assert!(!reopened.settings.haptics_enabled);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v046_vault_masking_safe_preview_xor_toggle_and_zeroize_on_lock() {
        let dir = temp_dir("v046_vault_masking");
        let now = Instant::now();
        {
            let mut ctrl = AppController::open(&dir).unwrap();
            // Default is masked (shoulder-surfing safe)
            assert!(ctrl.settings.mask_vault_secrets);
            assert!(!ctrl.vault_reveal_all);

            // Unlock Vault & save two secrets (short + long multi-line)
            ctrl.unlock_vault(b"master-pass-046", Argon2Params::fast_for_tests())
                .unwrap();

            ctrl.ingest_clipboard_payload(
                &RawClipboardPayload {
                    plain_text: Some(
                        "line1_secret_token_alpha_beta_gamma\nline2_extra_value\nline3_hidden"
                            .to_string(),
                    ),
                    source_app: Some("Notes".to_string()),
                    ..RawClipboardPayload::default()
                },
                now,
            )
            .unwrap();
            let id_long = ctrl.save_clip_to_vault(0).unwrap().unwrap();

            std::thread::sleep(std::time::Duration::from_millis(2));
            ctrl.ingest_clipboard_payload(
                &RawClipboardPayload {
                    plain_text: Some("short-token-42".to_string()),
                    source_app: Some("Notes".to_string()),
                    ..RawClipboardPayload::default()
                },
                Instant::now(),
            )
            .unwrap();
            let id_short = ctrl.save_clip_to_vault(0).unwrap().unwrap();

            ctrl.set_tab(ActiveTab::Vault).unwrap();
            assert_eq!(ctrl.vault_items.len(), 2);

            let idx_short = ctrl
                .vault_items
                .iter()
                .position(|i| i.id == id_short)
                .unwrap();
            let idx_long = ctrl
                .vault_items
                .iter()
                .position(|i| i.id == id_long)
                .unwrap();

            // Initially masked: safe preview returns None
            assert!(!ctrl.is_vault_item_revealed(&id_short));
            assert_eq!(ctrl.vault_item_safe_preview(idx_short), None);

            // Per-card Eye toggle reveals ONLY the clicked card
            assert!(ctrl.toggle_vault_item_reveal(&id_short));
            assert!(ctrl.is_vault_item_revealed(&id_short));
            assert!(!ctrl.is_vault_item_revealed(&id_long));
            assert_eq!(
                ctrl.vault_item_safe_preview(idx_short).as_deref(),
                Some("short-token-42")
            );
            assert_eq!(ctrl.vault_item_safe_preview(idx_long), None);

            // Global chrome Reveal toggle reveals all, and Smart Safe Preview caps at 36 chars + "…"
            assert!(ctrl.toggle_vault_reveal_all());
            assert!(ctrl.is_vault_item_revealed(&id_short));
            assert!(ctrl.is_vault_item_revealed(&id_long));
            let long_preview = ctrl.vault_item_safe_preview(idx_long).unwrap();
            assert!(long_preview.ends_with('…'));
            assert!(long_preview.chars().count() <= 38); // <= 36 chars + optional newline + ellipsis
            assert!(!long_preview.contains("line3_hidden"));

            // Per-card Eye XOR override hides a single card while global reveal is active
            assert!(!ctrl.toggle_vault_item_reveal(&id_short));
            assert!(!ctrl.is_vault_item_revealed(&id_short));
            assert!(ctrl.is_vault_item_revealed(&id_long));

            // Locking Vault immediately clears reveal overrides and zeroizes preview cache
            ctrl.lock_vault();
            assert!(!ctrl.is_vault_item_revealed(&id_long));
            assert!(ctrl.vault_preview_cache.is_empty());
            assert!(ctrl.vault_toggled_ids.is_empty());

            // Changing default setting to unmasked persists across restart
            ctrl.set_mask_vault_secrets(false);
            assert!(!ctrl.settings.mask_vault_secrets);
            assert!(ctrl.vault_reveal_all);
        }

        let reopened = AppController::open(&dir).unwrap();
        assert!(!reopened.settings.mask_vault_secrets);
        assert!(reopened.vault_reveal_all);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
