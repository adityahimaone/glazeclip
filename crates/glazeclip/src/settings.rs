//! Persistent application settings and Settings modal navigation sections for GlazeClip v0.2.

use glaze_core::theme::{
    AccentPreset, ColorMode, GlazeTheme, PanelEdge, PanelFrameMode, ShelfDensity,
};
use glaze_storage::HistoryStore;
use serde::{Deserialize, Serialize};

/// Key used to store serialized [`AppSettings`] JSON in `HistoryStore`'s `settings_kv` table.
pub const APP_SETTINGS_KV_KEY: &str = "app_settings_v2";

/// Sections displayed in the GlazeClip Settings window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsSection {
    #[default]
    General,
    Appearance,
    PanelDock,
    Pinboards,
    PrivacyVault,
    SyncUpdates,
}

impl SettingsSection {
    /// Returns all settings sections in sidebar display order.
    pub const fn all() -> &'static [Self] {
        &[
            Self::General,
            Self::Appearance,
            Self::PanelDock,
            Self::Pinboards,
            Self::PrivacyVault,
            Self::SyncUpdates,
        ]
    }

    /// Human-readable sidebar label for this section.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::PanelDock => "Panel & Dock",
            Self::Pinboards => "Pinboards",
            Self::PrivacyVault => "Privacy & Vault",
            Self::SyncUpdates => "Sync & Updates",
        }
    }
}

/// User-configurable GlazeClip preferences persisted as JSON in `history.db`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub theme: GlazeTheme,
    pub color_mode: ColorMode,
    pub accent: AccentPreset,
    pub panel_edge: PanelEdge,
    pub frame_mode: PanelFrameMode,
    pub density: ShelfDensity,
    pub panel_pinned: bool,
    pub always_plain_text: bool,
    pub auto_strip_tracking_url: bool,
    pub max_history_clips: usize,
    pub vault_idle_secs: u64,
    pub vault_clear_secs: u64,
    pub launch_at_login: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: GlazeTheme::LiquidGlaze,
            color_mode: ColorMode::System,
            accent: AccentPreset::Cyan,
            panel_edge: PanelEdge::Bottom,
            frame_mode: PanelFrameMode::FloatingDeck,
            density: ShelfDensity::Comfortable,
            panel_pinned: false,
            always_plain_text: false,
            auto_strip_tracking_url: false,
            max_history_clips: 1000,
            vault_idle_secs: 180,
            vault_clear_secs: 20,
            launch_at_login: false,
        }
    }
}

impl AppSettings {
    /// Loads settings from `store`'s `settings_kv` table under [`APP_SETTINGS_KV_KEY`],
    /// falling back to [`AppSettings::default`] if absent or malformed.
    pub fn load_from_store(store: &HistoryStore) -> Self {
        match store.get_setting(APP_SETTINGS_KV_KEY) {
            Ok(Some(raw)) => serde_json::from_str(&raw).unwrap_or_default(),
            _ => Self::default(),
        }
    }

    /// Serializes and saves settings to `store`'s `settings_kv` table under [`APP_SETTINGS_KV_KEY`].
    pub fn save_to_store(&self, store: &HistoryStore) -> Result<(), String> {
        let json = serde_json::to_string(self)
            .map_err(|e| format!("failed to serialize AppSettings: {e}"))?;
        store
            .set_setting(APP_SETTINGS_KV_KEY, &json)
            .map_err(|e| format!("failed to save AppSettings: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip_in_history_store() {
        let store = HistoryStore::open_in_memory().unwrap();
        assert_eq!(AppSettings::load_from_store(&store), AppSettings::default());

        let custom = AppSettings {
            theme: GlazeTheme::TokyoDusk,
            color_mode: ColorMode::Dark,
            accent: AccentPreset::Violet,
            panel_edge: PanelEdge::Right,
            frame_mode: PanelFrameMode::FlushDocked,
            density: ShelfDensity::Compact,
            panel_pinned: true,
            always_plain_text: true,
            auto_strip_tracking_url: true,
            max_history_clips: 500,
            vault_idle_secs: 300,
            vault_clear_secs: 30,
            launch_at_login: true,
        };
        custom.save_to_store(&store).unwrap();
        let loaded = AppSettings::load_from_store(&store);
        assert_eq!(loaded, custom);
    }

    #[test]
    fn settings_sections_have_display_names() {
        assert_eq!(SettingsSection::all().len(), 6);
        for &sec in SettingsSection::all() {
            assert!(!sec.display_name().is_empty());
        }
    }
}
