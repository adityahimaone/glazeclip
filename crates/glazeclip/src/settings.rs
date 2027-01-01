//! Persistent application settings and Settings modal navigation sections for GlazeClip v0.4.

use glaze_core::icons::GlazeIcon;
use glaze_core::model::Rgba;
use glaze_core::theme::{
    AccentPreset, ColorMode, GlazeTheme, PanelEdge, PanelFrameMode, ShelfDensity,
};
use glaze_storage::HistoryStore;
use serde::{Deserialize, Serialize};

/// Primary key used to store serialized [`AppSettings`] JSON in `HistoryStore`'s `settings_kv` table.
/// Retained as `"app_settings_v2"` with `#[serde(default)]` so existing v0.2 user preferences migrate seamlessly.
pub const APP_SETTINGS_KV_KEY: &str = "app_settings_v2";

/// Alternate v0.3 key checked during backward-compatible loading if [`APP_SETTINGS_KV_KEY`] is absent.
pub const APP_SETTINGS_V3_KV_KEY: &str = "app_settings_v3";

/// Sections displayed in the GlazeClip Settings window (Oyenza Studio sidebar organization).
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
    About,
}

impl SettingsSection {
    /// Returns the 6 primary settings sections shown in the top sidebar list.
    pub const fn sidebar_main() -> &'static [Self] {
        &[
            Self::General,
            Self::Appearance,
            Self::PanelDock,
            Self::Pinboards,
            Self::PrivacyVault,
            Self::SyncUpdates,
        ]
    }

    /// Returns all 7 settings sections in sidebar display order (6 main + `About` pinned at bottom).
    pub const fn all() -> &'static [Self] {
        &[
            Self::General,
            Self::Appearance,
            Self::PanelDock,
            Self::Pinboards,
            Self::PrivacyVault,
            Self::SyncUpdates,
            Self::About,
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
            Self::About => "About",
        }
    }

    /// Vector icon rendered inside the sidebar's macOS System Settings rounded tile.
    pub const fn icon(self) -> GlazeIcon {
        match self {
            Self::General => GlazeIcon::Gear,
            Self::Appearance => GlazeIcon::Eye,
            Self::PanelDock => GlazeIcon::Dock,
            Self::Pinboards => GlazeIcon::Folder,
            Self::PrivacyVault => GlazeIcon::Shield,
            Self::SyncUpdates => GlazeIcon::Sync,
            Self::About => GlazeIcon::Info,
        }
    }

    /// macOS System Settings rounded-tile badge color for this sidebar section.
    pub const fn badge_color(self) -> Rgba {
        match self {
            Self::General => Rgba::rgb(0x8E, 0x8E, 0x93),
            Self::Appearance => Rgba::rgb(0x0A, 0x84, 0xFF),
            Self::PanelDock => Rgba::rgb(0x5E, 0x5C, 0xE6),
            Self::Pinboards => Rgba::rgb(0xFF, 0x9F, 0x0A),
            Self::PrivacyVault => Rgba::rgb(0x30, 0xD1, 0x58),
            Self::SyncUpdates => Rgba::rgb(0x32, 0xAD, 0xE6),
            Self::About => Rgba::rgb(0x63, 0x63, 0x66),
        }
    }
}

const fn default_true() -> bool {
    true
}

/// Customizable global hotkey for opening the GlazeClip dock on Windows (`RegisterHotKey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WindowsHotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    /// Win32 Virtual-Key code (e.g. `0x56` = `'V'`, `0x20` = `Space`, `0x70..=0x7B` = `F1..F12`).
    pub vk: u32,
}

impl Default for WindowsHotkey {
    fn default() -> Self {
        Self {
            ctrl: true,
            alt: false,
            shift: true,
            win: false,
            vk: b'V' as u32,
        }
    }
}

impl WindowsHotkey {
    /// Quick-select hotkey presets exposed in Windows `Settings -> General`.
    pub const fn presets() -> [(&'static str, Self); 4] {
        [
            (
                "Ctrl+Shift+V",
                Self {
                    ctrl: true,
                    alt: false,
                    shift: true,
                    win: false,
                    vk: b'V' as u32,
                },
            ),
            (
                "Alt+Space",
                Self {
                    ctrl: false,
                    alt: true,
                    shift: false,
                    win: false,
                    vk: 0x20,
                },
            ),
            (
                "Ctrl+Alt+V",
                Self {
                    ctrl: true,
                    alt: true,
                    shift: false,
                    win: false,
                    vk: b'V' as u32,
                },
            ),
            (
                "Alt+V",
                Self {
                    ctrl: false,
                    alt: true,
                    shift: false,
                    win: false,
                    vk: b'V' as u32,
                },
            ),
        ]
    }

    /// Safe session-only fallback hotkeys attempted on startup if the configured hotkey is busy.
    pub const fn startup_fallbacks() -> [Self; 2] {
        [
            Self {
                ctrl: true,
                alt: true,
                shift: false,
                win: false,
                vk: b'V' as u32,
            },
            Self {
                ctrl: false,
                alt: true,
                shift: true,
                win: false,
                vk: b'V' as u32,
            },
        ]
    }

    /// Returns a human-readable key name for supported Win32 Virtual-Key codes.
    pub fn key_label(vk: u32) -> Option<String> {
        match vk {
            0x41..=0x5A => Some((vk as u8 as char).to_string()),
            0x30..=0x39 => Some((vk as u8 as char).to_string()),
            0x70..=0x7B => Some(format!("F{}", vk - 0x6F)),
            0x20 => Some("Space".to_string()),
            0x2D => Some("Insert".to_string()),
            0x24 => Some("Home".to_string()),
            0x23 => Some("End".to_string()),
            0xC0 => Some("`".to_string()),
            0xBD => Some("-".to_string()),
            0xBB => Some("=".to_string()),
            0xDB => Some("[".to_string()),
            0xDD => Some("]".to_string()),
            0xBA => Some(";".to_string()),
            0xDE => Some("'".to_string()),
            0xBC => Some(",".to_string()),
            0xBE => Some(".".to_string()),
            0xBF => Some("/".to_string()),
            0xDC => Some("\\".to_string()),
            _ => None,
        }
    }

    /// Validates that the shortcut uses a supported non-modifier key and safe modifier combination.
    pub fn is_valid(self) -> bool {
        if Self::key_label(self.vk).is_none() {
            return false;
        }
        let has_primary_mod = self.ctrl || self.alt || self.win;
        if has_primary_mod {
            return true;
        }
        // Disallow Shift-only bindings on normal typing keys (allow F1..F12 / Insert / Home / End).
        self.shift && matches!(self.vk, 0x70..=0x7B | 0x2D | 0x24 | 0x23)
    }

    /// Formats the shortcut as e.g. `"Ctrl+Shift+V"` or `"Alt+Space"`.
    pub fn display_label(self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(5);
        if self.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        if self.win {
            parts.push("Win".to_string());
        }
        parts.push(Self::key_label(self.vk).unwrap_or_else(|| format!("0x{:02X}", self.vk)));
        parts.join("+")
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
    /// Always show `⌘1`–`⌘9` badges on cards instead of revealing dynamically while holding `⌘`.
    #[serde(default)]
    pub always_show_shortcuts: bool,
    /// Fetch Open Graph metadata & favicons for safe public HTTPS links (ADR-030).
    #[serde(default = "default_true")]
    pub fetch_link_previews: bool,
    /// Trigger subtle trackpad haptic tap feedback on copy/paste.
    #[serde(default = "default_true")]
    pub haptics_enabled: bool,
    /// Lets another app of this user pin or copy a clip (ADR-044). Off until the owner says so.
    #[serde(default)]
    pub allow_local_control: bool,
    /// Mask unlocked Vault secret previews as `••••••••••••` by default until revealed via Eye icon (ADR-041).
    #[serde(default = "default_true")]
    pub mask_vault_secrets: bool,
    /// Automatically discover and sync clips over Tailscale with devices on the same Tailscale account (ADR-042).
    #[serde(default = "default_true")]
    pub tailscale_auto_sync: bool,
    /// Automatically write newly arrived remote synced clips to the active OS clipboard for instant paste (ADR-042).
    #[serde(default = "default_true")]
    pub universal_clipboard: bool,
    /// Customizable Windows global hotkey to toggle the dock (default: `Ctrl+Shift+V`).
    #[serde(default)]
    pub windows_hotkey: WindowsHotkey,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: GlazeTheme::LiquidGlaze,
            color_mode: ColorMode::System,
            accent: AccentPreset::Cyan,
            panel_edge: PanelEdge::Bottom,
            frame_mode: PanelFrameMode::FlushDocked,
            density: ShelfDensity::Comfortable,
            panel_pinned: false,
            always_plain_text: false,
            auto_strip_tracking_url: false,
            max_history_clips: 1000,
            vault_idle_secs: 180,
            vault_clear_secs: 20,
            launch_at_login: false,
            always_show_shortcuts: false,
            fetch_link_previews: true,
            haptics_enabled: true,
            allow_local_control: false,
            mask_vault_secrets: true,
            tailscale_auto_sync: true,
            universal_clipboard: true,
            windows_hotkey: WindowsHotkey::default(),
        }
    }
}

impl AppSettings {
    /// Loads settings backward-compatibly from `store`'s `settings_kv` table under
    /// [`APP_SETTINGS_KV_KEY`] (`"app_settings_v2"`) or [`APP_SETTINGS_V3_KV_KEY`] (`"app_settings_v3"`),
    /// falling back to [`AppSettings::default`] if absent or malformed.
    pub fn load_from_store(store: &HistoryStore) -> Self {
        for key in [APP_SETTINGS_KV_KEY, APP_SETTINGS_V3_KV_KEY] {
            if let Ok(Some(raw)) = store.get_setting(key) {
                if let Ok(parsed) = serde_json::from_str::<Self>(&raw) {
                    return parsed;
                }
            }
        }
        Self::default()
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
        let defaults = AppSettings::default();
        assert_eq!(defaults.frame_mode, PanelFrameMode::FlushDocked);
        assert!(!defaults.always_show_shortcuts);
        assert!(defaults.fetch_link_previews);
        assert!(defaults.haptics_enabled);
        assert!(defaults.mask_vault_secrets);
        assert!(defaults.tailscale_auto_sync);
        assert!(defaults.universal_clipboard);
        assert_eq!(AppSettings::load_from_store(&store), defaults);

        let custom = AppSettings {
            theme: GlazeTheme::TokyoDusk,
            color_mode: ColorMode::Dark,
            accent: AccentPreset::Violet,
            panel_edge: PanelEdge::Right,
            frame_mode: PanelFrameMode::FloatingDeck,
            density: ShelfDensity::Compact,
            panel_pinned: true,
            always_plain_text: true,
            auto_strip_tracking_url: true,
            max_history_clips: 500,
            vault_idle_secs: 300,
            vault_clear_secs: 30,
            launch_at_login: true,
            always_show_shortcuts: true,
            fetch_link_previews: false,
            haptics_enabled: false,
            allow_local_control: false,
            mask_vault_secrets: false,
            tailscale_auto_sync: false,
            universal_clipboard: false,
            windows_hotkey: WindowsHotkey {
                ctrl: false,
                alt: true,
                shift: false,
                win: false,
                vk: 0x20,
            },
        };
        custom.save_to_store(&store).unwrap();
        let loaded = AppSettings::load_from_store(&store);
        assert_eq!(loaded, custom);
        assert_eq!(loaded.windows_hotkey.display_label(), "Alt+Space");
    }

    #[test]
    fn windows_hotkey_validation_and_labels() {
        let def = WindowsHotkey::default();
        assert!(def.is_valid());
        assert_eq!(def.display_label(), "Ctrl+Shift+V");

        for (label, preset) in WindowsHotkey::presets() {
            assert!(preset.is_valid());
            assert_eq!(preset.display_label(), label);
        }

        // Reject bare key or Shift+letter
        let shift_a = WindowsHotkey {
            ctrl: false,
            alt: false,
            shift: true,
            win: false,
            vk: b'A' as u32,
        };
        assert!(!shift_a.is_valid());

        let bare_v = WindowsHotkey {
            ctrl: false,
            alt: false,
            shift: false,
            win: false,
            vk: b'V' as u32,
        };
        assert!(!bare_v.is_valid());

        // Allow Shift+F8 and Ctrl+Alt+`
        let shift_f8 = WindowsHotkey {
            ctrl: false,
            alt: false,
            shift: true,
            win: false,
            vk: 0x77,
        };
        assert!(shift_f8.is_valid());
        assert_eq!(shift_f8.display_label(), "Shift+F8");
    }

    #[test]
    fn settings_loads_backward_compatibly_from_v2_partial_and_v3_keys() {
        // Partial v2 payload missing newer fields should fill defaults cleanly
        let store = HistoryStore::open_in_memory().unwrap();
        store
            .set_setting(
                APP_SETTINGS_KV_KEY,
                r#"{"theme":"pill","panel_edge":"left"}"#,
            )
            .unwrap();
        let loaded = AppSettings::load_from_store(&store);
        assert_eq!(loaded.theme, GlazeTheme::Pill);
        assert_eq!(loaded.panel_edge, PanelEdge::Left);
        assert_eq!(loaded.frame_mode, PanelFrameMode::FlushDocked);
        assert_eq!(loaded.max_history_clips, 1000);
        assert!(!loaded.always_show_shortcuts);
        assert!(loaded.fetch_link_previews);
        assert!(loaded.haptics_enabled);

        // Fallback to app_settings_v3 when app_settings_v2 is absent
        let store_v3 = HistoryStore::open_in_memory().unwrap();
        store_v3
            .set_setting(
                APP_SETTINGS_V3_KV_KEY,
                r#"{"theme":"glass","accent":"emerald"}"#,
            )
            .unwrap();
        let loaded_v3 = AppSettings::load_from_store(&store_v3);
        assert_eq!(loaded_v3.theme, GlazeTheme::LiquidGlaze);
        assert_eq!(loaded_v3.accent, AccentPreset::Emerald);
    }

    #[test]
    fn settings_sections_have_display_names_icons_and_badges() {
        assert_eq!(SettingsSection::sidebar_main().len(), 6);
        assert_eq!(SettingsSection::all().len(), 7);
        assert_eq!(SettingsSection::all().last(), Some(&SettingsSection::About));
        for &sec in SettingsSection::all() {
            assert!(!sec.display_name().is_empty());
            assert!(!sec.icon().parts().is_empty());
            assert_eq!(sec.badge_color().a, 255);
        }
    }
}
