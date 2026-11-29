//! Core domain models for GlazeClip.

use serde::{Deserialize, Serialize};

/// RGBA color represented as 8-bit channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Returns `#RRGGBB` uppercase hex string.
    pub fn to_hex_rgb(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// Returns normalized floating-point `[r, g, b, a]` in `0.0..=1.0`.
    pub fn to_f32_array(self) -> [f32; 4] {
        [
            f32::from(self.r) / 255.0,
            f32::from(self.g) / 255.0,
            f32::from(self.b) / 255.0,
            f32::from(self.a) / 255.0,
        ]
    }
}

/// Classification kind of a clipboard item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClipKind {
    Text,
    Code,
    Image,
    Link,
    File,
    Color,
}

impl ClipKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Code => "code",
            Self::Image => "image",
            Self::Link => "link",
            Self::File => "file",
            Self::Color => "color",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "text" => Some(Self::Text),
            "code" => Some(Self::Code),
            "image" => Some(Self::Image),
            "link" => Some(Self::Link),
            "file" => Some(Self::File),
            "color" => Some(Self::Color),
            _ => None,
        }
    }
}

/// A persisted clipboard item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clip {
    pub id: String,
    pub content_hash: String,
    pub kind: ClipKind,
    pub text_content: Option<String>,
    pub preview: String,
    pub source_app: Option<String>,
    pub source_bundle_id: Option<String>,
    pub language: Option<String>,
    pub domain: Option<String>,
    pub color_hex: Option<String>,
    pub color_rgba: Option<Rgba>,
    pub image_width: Option<u32>,
    pub image_height: Option<u32>,
    pub file_paths: Vec<String>,
    pub byte_size: u64,
    pub pinned: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// A user-defined collection (pinboard / folder) of clips.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Collection {
    pub id: String,
    pub name: String,
    pub color_hex: Option<String>,
    pub icon: Option<String>,
    pub sort_order: i32,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Membership record linking a clip to a collection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionItem {
    pub collection_id: String,
    pub clip_id: String,
    pub sort_order: i32,
    pub added_at_ms: i64,
}

/// Relative date range filter for searching clips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DateFilter {
    Any,
    Today,
    Last7Days,
    Last30Days,
    Custom { from_ms: i64, to_ms: i64 },
}

/// Query filter for listing or searching clips.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ClipFilter {
    pub query: Option<String>,
    pub kind: Option<ClipKind>,
    pub collection_id: Option<String>,
    pub source_app: Option<String>,
    pub pinned_only: bool,
    pub date: Option<DateFilter>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

/// Privacy markers reported by the OS pasteboard (e.g. 1Password, Keychain, ConcealedType).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PrivacyMarkers {
    pub concealed: bool,
    pub transient: bool,
    pub auto_generated: bool,
    pub exclude_from_cloud: bool,
}

impl PrivacyMarkers {
    /// Returns `true` if any marker indicates the clip should not be persisted to history.
    pub const fn should_ignore(self) -> bool {
        self.concealed || self.transient
    }
}

/// Raw payload captured from the OS clipboard before classification.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RawClipboardPayload {
    pub plain_text: Option<String>,
    pub rtf: Option<Vec<u8>>,
    pub html: Option<String>,
    pub image_bytes: Option<Vec<u8>>,
    pub file_paths: Vec<String>,
    pub source_app: Option<String>,
    pub source_bundle_id: Option<String>,
    pub privacy: PrivacyMarkers,
    pub captured_at_ms: i64,
}
