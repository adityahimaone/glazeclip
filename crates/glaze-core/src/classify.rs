//! Strict-precedence clipboard content classifier.
//!
//! Precedence: `Color` -> `Image` -> `File` -> `Link` -> `Code` -> `Text`.

use serde::{Deserialize, Serialize};

use crate::model::{ClipKind, RawClipboardPayload, Rgba};

/// Parsed color metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorInfo {
    /// Normalized `#RRGGBB` uppercase hex string.
    pub hex: String,
    /// Parsed 8-bit RGBA channels.
    pub rgba: Rgba,
}

/// Detected programming / markup language for `ClipKind::Code`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CodeLanguage {
    Rust,
    TypeScript,
    JavaScript,
    Python,
    Go,
    Swift,
    Cpp,
    Sql,
    Json,
    Shell,
    Html,
    Css,
}

impl CodeLanguage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::JavaScript => "javascript",
            Self::Python => "python",
            Self::Go => "go",
            Self::Swift => "swift",
            Self::Cpp => "cpp",
            Self::Sql => "sql",
            Self::Json => "json",
            Self::Shell => "shell",
            Self::Html => "html",
            Self::Css => "css",
        }
    }
}

/// Output of classifying a `RawClipboardPayload` or text string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassificationResult {
    pub kind: ClipKind,
    pub preview: String,
    pub char_count: usize,
    pub color: Option<ColorInfo>,
    pub image_dimensions: Option<(u32, u32)>,
    pub domain: Option<String>,
    pub language: Option<CodeLanguage>,
}

const PREVIEW_MAX_CHARS: usize = 240;

/// Classifies a raw clipboard payload using strict precedence:
/// `Color` -> `Image` -> `File` -> `Link` -> `Code` -> `Text`.
pub fn classify_payload(payload: &RawClipboardPayload) -> ClassificationResult {
    let trimmed_text = payload.plain_text.as_deref().map(str::trim).unwrap_or("");

    // 1. Color (only when text is present and parses as a color)
    if !trimmed_text.is_empty() {
        if let Some(color) = parse_color(trimmed_text) {
            return ClassificationResult {
                kind: ClipKind::Color,
                preview: color.hex.clone(),
                char_count: trimmed_text.chars().count(),
                color: Some(color),
                image_dimensions: None,
                domain: None,
                language: None,
            };
        }
    }

    // 2. Image
    if let Some(bytes) = payload.image_bytes.as_deref() {
        if !bytes.is_empty() {
            let dims = parse_image_dimensions(bytes);
            let preview = match dims {
                Some((w, h)) => format!("{w}×{h} image"),
                None => format!("Image ({} bytes)", bytes.len()),
            };
            return ClassificationResult {
                kind: ClipKind::Image,
                preview,
                char_count: 0,
                color: None,
                image_dimensions: dims,
                domain: None,
                language: None,
            };
        }
    }

    // 3. File
    if !payload.file_paths.is_empty() {
        let preview = if payload.file_paths.len() == 1 {
            file_basename(&payload.file_paths[0]).to_string()
        } else {
            format!(
                "{} (+{} more)",
                file_basename(&payload.file_paths[0]),
                payload.file_paths.len() - 1
            )
        };
        return ClassificationResult {
            kind: ClipKind::File,
            preview,
            char_count: payload.file_paths.len(),
            color: None,
            image_dimensions: None,
            domain: None,
            language: None,
        };
    }

    // 4-6. Text-based classification (Link -> Code -> Text)
    classify_text(payload.plain_text.as_deref().unwrap_or(""))
}

/// Classifies plain text using strict precedence: `Color` -> `Link` -> `Code` -> `Text`.
pub fn classify_text(text: &str) -> ClassificationResult {
    let trimmed = text.trim();
    let char_count = text.chars().count();

    if let Some(color) = parse_color(trimmed) {
        return ClassificationResult {
            kind: ClipKind::Color,
            preview: color.hex.clone(),
            char_count,
            color: Some(color),
            image_dimensions: None,
            domain: None,
            language: None,
        };
    }

    if let Some(domain) = parse_http_url_domain(trimmed) {
        return ClassificationResult {
            kind: ClipKind::Link,
            preview: make_preview(trimmed),
            char_count,
            color: None,
            image_dimensions: None,
            domain: Some(domain),
            language: None,
        };
    }

    if let Some(lang) = detect_code_language(trimmed) {
        return ClassificationResult {
            kind: ClipKind::Code,
            preview: make_preview(trimmed),
            char_count,
            color: None,
            image_dimensions: None,
            domain: None,
            language: Some(lang),
        };
    }

    ClassificationResult {
        kind: ClipKind::Text,
        preview: make_preview(trimmed),
        char_count,
        color: None,
        image_dimensions: None,
        domain: None,
        language: None,
    }
}

fn file_basename(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or(path)
}

fn make_preview(text: &str) -> String {
    let mut out = String::new();
    for (count, ch) in text.chars().enumerate() {
        if count >= PREVIEW_MAX_CHARS {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

/// Parses `#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`, `rgb(...)`, `rgba(...)`, `hsl(...)`, `hsla(...)`.
pub fn parse_color(input: &str) -> Option<ColorInfo> {
    let s = input.trim();
    if let Some(hex) = s.strip_prefix('#') {
        let rgba = parse_hex_color(hex)?;
        return Some(ColorInfo {
            hex: rgba.to_hex_rgb(),
            rgba,
        });
    }

    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgb(")
        .or_else(|| lower.strip_prefix("rgba("))
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let rgba = parse_rgb_func(inner)?;
        return Some(ColorInfo {
            hex: rgba.to_hex_rgb(),
            rgba,
        });
    }

    if let Some(inner) = lower
        .strip_prefix("hsl(")
        .or_else(|| lower.strip_prefix("hsla("))
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let rgba = parse_hsl_func(inner)?;
        return Some(ColorInfo {
            hex: rgba.to_hex_rgb(),
            rgba,
        });
    }

    None
}

fn parse_hex_color(hex: &str) -> Option<Rgba> {
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            Some(Rgba::rgb(r, g, b))
        }
        4 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            let a = u8::from_str_radix(&hex[3..4], 16).ok()? * 17;
            Some(Rgba::new(r, g, b, a))
        }
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some(Rgba::rgb(r, g, b))
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            Some(Rgba::new(r, g, b, a))
        }
        _ => None,
    }
}

fn parse_rgb_func(inner: &str) -> Option<Rgba> {
    let parts: Vec<&str> = inner
        .split([',', '/'])
        .flat_map(|chunk| chunk.split_whitespace())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() != 3 && parts.len() != 4 {
        return None;
    }
    let r = parse_u8_channel(parts[0])?;
    let g = parse_u8_channel(parts[1])?;
    let b = parse_u8_channel(parts[2])?;
    let a = if parts.len() == 4 {
        parse_alpha_channel(parts[3])?
    } else {
        255
    };
    Some(Rgba::new(r, g, b, a))
}

fn parse_u8_channel(token: &str) -> Option<u8> {
    if let Some(pct) = token.strip_suffix('%') {
        let v: f32 = pct.parse().ok()?;
        if !(0.0..=100.0).contains(&v) {
            return None;
        }
        Some((v * 2.55).round() as u8)
    } else {
        let v: u16 = token.parse().ok()?;
        if v > 255 {
            return None;
        }
        Some(v as u8)
    }
}

fn parse_alpha_channel(token: &str) -> Option<u8> {
    if let Some(pct) = token.strip_suffix('%') {
        let v: f32 = pct.parse().ok()?;
        if !(0.0..=100.0).contains(&v) {
            return None;
        }
        Some((v * 2.55).round() as u8)
    } else {
        let v: f32 = token.parse().ok()?;
        if !(0.0..=1.0).contains(&v) {
            return None;
        }
        Some((v * 255.0).round() as u8)
    }
}

fn parse_hsl_func(inner: &str) -> Option<Rgba> {
    let parts: Vec<&str> = inner
        .split([',', '/'])
        .flat_map(|chunk| chunk.split_whitespace())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() != 3 && parts.len() != 4 {
        return None;
    }
    let h_str = parts[0].strip_suffix("deg").unwrap_or(parts[0]);
    let h: f32 = h_str.parse().ok()?;
    let s: f32 = parts[1].strip_suffix('%')?.parse().ok()?;
    let l: f32 = parts[2].strip_suffix('%')?.parse().ok()?;
    if !(0.0..=100.0).contains(&s) || !(0.0..=100.0).contains(&l) {
        return None;
    }
    let a = if parts.len() == 4 {
        parse_alpha_channel(parts[3])?
    } else {
        255
    };

    let h = ((h % 360.0) + 360.0) % 360.0;
    let s = s / 100.0;
    let l = l / 100.0;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r1, g1, b1) = match h {
        h if h < 60.0 => (c, x, 0.0),
        h if h < 120.0 => (x, c, 0.0),
        h if h < 180.0 => (0.0, c, x),
        h if h < 240.0 => (0.0, x, c),
        h if h < 300.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    Some(Rgba::new(
        ((r1 + m) * 255.0).round() as u8,
        ((g1 + m) * 255.0).round() as u8,
        ((b1 + m) * 255.0).round() as u8,
        a,
    ))
}

/// Pure-Rust image dimension parser supporting PNG, JPEG, TIFF, and BMP.
pub fn parse_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    parse_png_dimensions(bytes)
        .or_else(|| parse_jpeg_dimensions(bytes))
        .or_else(|| parse_bmp_dimensions(bytes))
        .or_else(|| parse_tiff_dimensions(bytes))
}

fn parse_png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 24 || &bytes[0..8] != PNG_SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if w == 0 || h == 0 {
        return None;
    }
    Some((w, h))
}

fn parse_jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let marker = bytes[i];
        i += 1;
        // Standalone markers without length
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            continue;
        }
        if i + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > bytes.len() {
            break;
        }
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof && seg_len >= 7 {
            let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
            let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
            if w > 0 && h > 0 {
                return Some((w, h));
            }
        }
        i += seg_len;
    }
    None
}

fn parse_bmp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 26 || &bytes[0..2] != b"BM" {
        return None;
    }
    let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
    let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]).unsigned_abs();
    if w <= 0 || h == 0 {
        return None;
    }
    Some((w as u32, h))
}

fn parse_tiff_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 8 {
        return None;
    }
    let le = match &bytes[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let read_u16 = |off: usize| -> Option<u16> {
        let slice = bytes.get(off..off + 2)?;
        Some(if le {
            u16::from_le_bytes([slice[0], slice[1]])
        } else {
            u16::from_be_bytes([slice[0], slice[1]])
        })
    };
    let read_u32 = |off: usize| -> Option<u32> {
        let slice = bytes.get(off..off + 4)?;
        Some(if le {
            u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]])
        } else {
            u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]])
        })
    };

    if read_u16(2)? != 42 {
        return None;
    }
    let ifd_offset = read_u32(4)? as usize;
    let entry_count = read_u16(ifd_offset)? as usize;

    let mut width: Option<u32> = None;
    let mut height: Option<u32> = None;

    for idx in 0..entry_count {
        let base = ifd_offset + 2 + idx * 12;
        if base + 12 > bytes.len() {
            break;
        }
        let tag = read_u16(base)?;
        let field_type = read_u16(base + 2)?;
        let val = match field_type {
            3 => u32::from(read_u16(base + 8)?), // SHORT
            4 => read_u32(base + 8)?,            // LONG
            _ => continue,
        };
        match tag {
            256 => width = Some(val),
            257 => height = Some(val),
            _ => {}
        }
        if let (Some(w), Some(h)) = (width, height) {
            if w > 0 && h > 0 {
                return Some((w, h));
            }
        }
    }
    None
}

/// Validates a single-token `http://` or `https://` URL and extracts its display domain badge.
pub fn parse_http_url_domain(input: &str) -> Option<String> {
    let s = input.trim();
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return None;
    }
    let rest = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))?;
    if rest.is_empty() {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = if let Some(stripped) = host_port.strip_prefix('[') {
        stripped.split(']').next()?
    } else {
        host_port.split(':').next()?
    };
    if host.is_empty() {
        return None;
    }
    let lower = host.to_ascii_lowercase();
    let is_valid_host = lower == "localhost"
        || (lower.contains('.')
            && !lower.starts_with('.')
            && !lower.ends_with('.')
            && lower
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'));
    if !is_valid_host {
        return None;
    }
    let badge = lower.strip_prefix("www.").unwrap_or(&lower);
    Some(badge.to_string())
}

/// Multi-signal heuristic detector for common programming and markup languages.
pub fn detect_code_language(input: &str) -> Option<CodeLanguage> {
    let s = input.trim();
    if s.len() < 4 {
        return None;
    }

    // JSON: strict structural check
    if ((s.starts_with('{') && s.ends_with('}')) || (s.starts_with('[') && s.ends_with(']')))
        && (s.contains("\":") || (s.starts_with('[') && s.contains('{') && s.contains("\":")))
    {
        return Some(CodeLanguage::Json);
    }

    // HTML
    if s.contains("<!DOCTYPE html")
        || s.contains("<html")
        || (s.contains("<div") && s.contains("</div>"))
        || (s.contains("<span") && s.contains("</span>"))
        || (s.contains("<section") && s.contains("</section>"))
    {
        return Some(CodeLanguage::Html);
    }

    // Shell shebang
    if s.starts_with("#!/bin/") || s.starts_with("#!/usr/bin/env ") {
        return Some(CodeLanguage::Shell);
    }

    let mut scores: [(CodeLanguage, u32); 12] = [
        (CodeLanguage::Rust, 0),
        (CodeLanguage::TypeScript, 0),
        (CodeLanguage::JavaScript, 0),
        (CodeLanguage::Python, 0),
        (CodeLanguage::Go, 0),
        (CodeLanguage::Swift, 0),
        (CodeLanguage::Cpp, 0),
        (CodeLanguage::Sql, 0),
        (CodeLanguage::Json, 0),
        (CodeLanguage::Shell, 0),
        (CodeLanguage::Html, 0),
        (CodeLanguage::Css, 0),
    ];

    let mut add = |lang: CodeLanguage, pts: u32| {
        for (l, score) in &mut scores {
            if *l == lang {
                *score += pts;
            }
        }
    };

    // Rust signals
    if s.contains("fn ") && s.contains('{') {
        add(CodeLanguage::Rust, 3);
    }
    if s.contains("let mut ") || s.contains("pub fn ") || s.contains("impl ") {
        add(CodeLanguage::Rust, 4);
    }
    if s.contains("println!(") || s.contains("match ") && s.contains("=>") {
        add(CodeLanguage::Rust, 3);
    }
    if s.contains("use ") && s.contains("::") && s.contains(';') {
        add(CodeLanguage::Rust, 3);
    }

    // TypeScript signals
    if s.contains("interface ") && s.contains('{') {
        add(CodeLanguage::TypeScript, 4);
    }
    if s.contains(": string") || s.contains(": number") || s.contains(": boolean") {
        add(CodeLanguage::TypeScript, 4);
    }
    if s.contains("export type ") || s.contains("readonly ") {
        add(CodeLanguage::TypeScript, 3);
    }

    // JavaScript signals
    if s.contains("const ") && s.contains("=>") {
        add(CodeLanguage::JavaScript, 3);
        add(CodeLanguage::TypeScript, 2);
    }
    if s.contains("function ") && s.contains('{') {
        add(CodeLanguage::JavaScript, 3);
        add(CodeLanguage::TypeScript, 2);
    }
    if s.contains("console.log(") || s.contains("document.querySelector") {
        add(CodeLanguage::JavaScript, 4);
    }

    // Python signals
    if s.contains("def ") && s.contains("):") {
        add(CodeLanguage::Python, 5);
    }
    if s.contains("import ") && (s.contains("from ") || s.contains('\n')) && !s.contains(';') {
        add(CodeLanguage::Python, 2);
    }
    if s.contains("elif ") || s.contains("if __name__ == \"__main__\":") {
        add(CodeLanguage::Python, 5);
    }

    // Go signals
    if s.contains("package ") && s.contains("func ") {
        add(CodeLanguage::Go, 5);
    }
    if s.contains("fmt.Print") || s.contains(":= ") && s.contains("func ") {
        add(CodeLanguage::Go, 4);
    }

    // Swift signals
    if s.contains("func ") && s.contains("->") && s.contains('{') {
        add(CodeLanguage::Swift, 4);
    }
    if s.contains("guard let ")
        || s.contains("import SwiftUI")
        || s.contains("struct ") && s.contains(": View")
    {
        add(CodeLanguage::Swift, 5);
    }

    // C / C++ signals
    if s.contains("#include <") || s.contains("#include \"") {
        add(CodeLanguage::Cpp, 5);
    }
    if s.contains("std::") || s.contains("int main(") {
        add(CodeLanguage::Cpp, 4);
    }

    // SQL signals
    let upper = s.to_ascii_uppercase();
    if upper.contains("SELECT ") && upper.contains(" FROM ") {
        add(CodeLanguage::Sql, 5);
    }
    if upper.contains("CREATE TABLE ")
        || upper.contains("INSERT INTO ")
        || upper.contains("UPDATE ") && upper.contains(" SET ")
    {
        add(CodeLanguage::Sql, 5);
    }

    // Shell signals
    if (s.contains("export ") && s.contains('='))
        || s.contains(" | grep ")
        || s.contains("curl -")
        || (s.contains("if [ ") && s.contains("fi"))
    {
        add(CodeLanguage::Shell, 4);
    }

    // CSS signals
    if s.contains('{')
        && s.contains('}')
        && (s.contains("display:")
            || s.contains("background-color:")
            || s.contains("margin:")
            || s.contains("padding:"))
    {
        add(CodeLanguage::Css, 4);
    }

    scores
        .into_iter()
        .filter(|(_, score)| *score >= 4)
        .max_by_key(|(_, score)| *score)
        .map(|(lang, _)| lang)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_rgb_and_hsl_colors() {
        let c1 = parse_color("#fff").unwrap();
        assert_eq!(c1.hex, "#FFFFFF");
        assert_eq!(c1.rgba, Rgba::rgb(255, 255, 255));

        let c2 = parse_color("#1e90ff80").unwrap();
        assert_eq!(c2.hex, "#1E90FF");
        assert_eq!(c2.rgba, Rgba::new(0x1E, 0x90, 0xFF, 0x80));

        let c3 = parse_color("rgb(10, 20, 30)").unwrap();
        assert_eq!(c3.hex, "#0A141E");

        let c4 = parse_color("hsl(120, 100%, 50%)").unwrap();
        assert_eq!(c4.hex, "#00FF00");
    }

    #[test]
    fn parses_png_and_bmp_dimensions() {
        let mut png = vec![0u8; 24];
        png[0..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[12..16].copy_from_slice(b"IHDR");
        png[16..20].copy_from_slice(&1920u32.to_be_bytes());
        png[20..24].copy_from_slice(&1080u32.to_be_bytes());
        assert_eq!(parse_image_dimensions(&png), Some((1920, 1080)));

        let mut bmp = vec![0u8; 26];
        bmp[0..2].copy_from_slice(b"BM");
        bmp[18..22].copy_from_slice(&640i32.to_le_bytes());
        bmp[22..26].copy_from_slice(&(-480i32).to_le_bytes());
        assert_eq!(parse_image_dimensions(&bmp), Some((640, 480)));
    }

    #[test]
    fn classifies_strict_precedence() {
        let payload = RawClipboardPayload {
            plain_text: Some("#FF5500".into()),
            file_paths: vec!["/tmp/a.txt".into()],
            ..Default::default()
        };
        let res = classify_payload(&payload);
        assert_eq!(res.kind, ClipKind::Color);

        let link = classify_text("https://www.rust-lang.org/learn");
        assert_eq!(link.kind, ClipKind::Link);
        assert_eq!(link.domain.as_deref(), Some("rust-lang.org"));

        let code = classify_text("pub fn main() {\n    let mut x = 1;\n    println!(\"{x}\");\n}");
        assert_eq!(code.kind, ClipKind::Code);
        assert_eq!(code.language, Some(CodeLanguage::Rust));

        let plain = classify_text("Just a normal note about lunch.");
        assert_eq!(plain.kind, ClipKind::Text);
    }
}
