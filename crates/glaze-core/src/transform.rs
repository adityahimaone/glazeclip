//! Paste transform utilities: plain-text XOR resolution, tracking-parameter stripping,
//! and context-menu text transformations.

use serde::{Deserialize, Serialize};

const TRACKING_PARAMS: &[&str] = &[
    "fbclid", "gclid", "dclid", "msclkid", "mc_cid", "mc_eid", "igshid", "yclid", "_hsenc",
    "_hsmi", "mkt_tok",
];

/// Text transformations exposed by clip context menus and quick actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextTransform {
    StripTrackingUrl,
    TrimWhitespace,
    Uppercase,
    Lowercase,
}

impl TextTransform {
    /// All built-in text transformations in menu display order.
    pub const fn all() -> &'static [Self] {
        &[
            Self::StripTrackingUrl,
            Self::TrimWhitespace,
            Self::Uppercase,
            Self::Lowercase,
        ]
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::StripTrackingUrl => "Strip Tracking Params",
            Self::TrimWhitespace => "Trim Whitespace",
            Self::Uppercase => "UPPERCASE",
            Self::Lowercase => "lowercase",
        }
    }
}

/// Applies the requested [`TextTransform`] to `input` and returns the transformed string.
pub fn apply_text_transform(input: &str, transform: TextTransform) -> String {
    match transform {
        TextTransform::StripTrackingUrl => {
            strip_tracking_url(input).unwrap_or_else(|| input.to_string())
        }
        TextTransform::TrimWhitespace => input.trim().to_string(),
        TextTransform::Uppercase => input.to_uppercase(),
        TextTransform::Lowercase => input.to_lowercase(),
    }
}

/// Resolves whether a paste operation should strip rich formatting.
///
/// `always_plain XOR shift_held`: holding Shift temporarily inverts the default preference.
#[inline]
pub const fn resolve_plain_text(always_plain: bool, shift_held: bool) -> bool {
    always_plain ^ shift_held
}

/// Strips known marketing/tracking query parameters (`utm_*`, `fbclid`, `gclid`, etc.)
/// from an `http://` or `https://` URL while preserving scheme, host, path,
/// non-tracking parameters (such as OAuth `code`/`state`/`token`), and `#fragment`.
///
/// Returns `Some(cleaned_url)` if at least one tracking parameter was removed,
/// or `None` if the input is not an HTTP(S) URL or contained no tracking parameters.
pub fn strip_tracking_url(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return None;
    }

    let (without_frag, fragment) = match trimmed.split_once('#') {
        Some((before, frag)) => (before, Some(frag)),
        None => (trimmed, None),
    };

    let (base, query) = without_frag.split_once('?')?;
    let mut kept = Vec::new();
    let mut removed_any = false;

    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let key = pair.split_once('=').map_or(pair, |(k, _)| k);
        if is_tracking_param(key) {
            removed_any = true;
        } else {
            kept.push(pair);
        }
    }

    if !removed_any {
        return None;
    }

    let mut out = String::with_capacity(trimmed.len());
    out.push_str(base);
    if !kept.is_empty() {
        out.push('?');
        out.push_str(&kept.join("&"));
    }
    if let Some(frag) = fragment {
        out.push('#');
        out.push_str(frag);
    }
    Some(out)
}

fn is_tracking_param(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.starts_with("utm_") || TRACKING_PARAMS.contains(&lower.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_xor_table() {
        assert!(!resolve_plain_text(false, false));
        assert!(resolve_plain_text(false, true));
        assert!(resolve_plain_text(true, false));
        assert!(!resolve_plain_text(true, true));
    }

    #[test]
    fn strips_tracking_params_and_preserves_oauth_and_fragment() {
        let url = "https://example.com/cb?utm_source=twitter&code=abc&fbclid=999&state=xyz#done";
        assert_eq!(
            strip_tracking_url(url).as_deref(),
            Some("https://example.com/cb?code=abc&state=xyz#done")
        );

        let all_tracking = "https://example.com/post?utm_medium=email&gclid=123#top";
        assert_eq!(
            strip_tracking_url(all_tracking).as_deref(),
            Some("https://example.com/post#top")
        );

        let clean = "https://example.com/oauth?token=123&state=ok";
        assert_eq!(strip_tracking_url(clean), None);
    }

    #[test]
    fn apply_text_transforms_all_variants() {
        assert_eq!(
            apply_text_transform(
                "https://glazeclip.dev/dl?utm_source=x&ref=1#top",
                TextTransform::StripTrackingUrl,
            ),
            "https://glazeclip.dev/dl?ref=1#top"
        );
        assert_eq!(
            apply_text_transform("not a url", TextTransform::StripTrackingUrl),
            "not a url"
        );
        assert_eq!(
            apply_text_transform("  \t hello world \n ", TextTransform::TrimWhitespace),
            "hello world"
        );
        assert_eq!(
            apply_text_transform("GlazeClip v0.3", TextTransform::Uppercase),
            "GLAZECLIP V0.3"
        );
        assert_eq!(
            apply_text_transform("GlazeClip v0.3", TextTransform::Lowercase),
            "glazeclip v0.3"
        );
    }
}
