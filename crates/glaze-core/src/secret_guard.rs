//! Pure-Rust ASCII secret scanner + Luhn payment card validator.
//!
//! Zero `regex` crate dependency. Secrets are wrapped in `EphemeralSecret`
//! with `Zeroizing<String>` and a 120-second TTL so they never touch disk.

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// Default ephemeral secret lifetime in milliseconds (120 seconds).
pub const SECRET_TTL_MS: i64 = 120_000;

/// Category of detected secret material.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretKind {
    AwsAccessKey,
    OpenAiKey,
    AnthropicKey,
    GitHubToken,
    GoogleApiKey,
    SlackToken,
    StripeKey,
    PemPrivateKey,
    Jwt,
    PaymentCard,
}

impl SecretKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::AwsAccessKey => "AWS Access Key",
            Self::OpenAiKey => "OpenAI API Key",
            Self::AnthropicKey => "Anthropic API Key",
            Self::GitHubToken => "GitHub Token",
            Self::GoogleApiKey => "Google API Key",
            Self::SlackToken => "Slack Token",
            Self::StripeKey => "Stripe Key",
            Self::PemPrivateKey => "PEM Private Key",
            Self::Jwt => "JSON Web Token",
            Self::PaymentCard => "Payment Card",
        }
    }
}

/// In-memory-only secret clip that auto-expires after `SECRET_TTL_MS`.
#[derive(Debug, Clone)]
pub struct EphemeralSecret {
    pub id: String,
    pub kind: SecretKind,
    pub masked_preview: String,
    pub raw: Zeroizing<String>,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
}

impl EphemeralSecret {
    pub fn new(id: String, kind: SecretKind, raw: String, created_at_ms: i64) -> Self {
        let masked_preview = mask_secret(&raw, kind);
        Self {
            id,
            kind,
            masked_preview,
            raw: Zeroizing::new(raw),
            created_at_ms,
            expires_at_ms: created_at_ms.saturating_add(SECRET_TTL_MS),
        }
    }

    pub const fn is_expired(&self, now_ms: i64) -> bool {
        now_ms >= self.expires_at_ms
    }
}

/// Scans `text` for known secret patterns or Luhn-valid payment cards.
pub fn detect_secret(text: &str) -> Option<SecretKind> {
    if contains_pem_private_key(text) {
        return Some(SecretKind::PemPrivateKey);
    }

    // Token-based prefix scans
    for token in text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '"' | '\'' | '`' | ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>'
            )
    }) {
        // Strip leading key=value prefixes like `API_KEY=sk-...`
        let candidate = token.rsplit('=').next().unwrap_or(token);
        if let Some(kind) = classify_secret_token(candidate) {
            return Some(kind);
        }
    }

    if contains_luhn_payment_card(text) {
        return Some(SecretKind::PaymentCard);
    }

    None
}

/// Convenience helper that wraps `text` in an `EphemeralSecret` if `detect_secret` matches.
pub fn guard_secret(id: String, text: &str, now_ms: i64) -> Option<EphemeralSecret> {
    let kind = detect_secret(text)?;
    Some(EphemeralSecret::new(id, kind, text.to_string(), now_ms))
}

fn contains_pem_private_key(text: &str) -> bool {
    let mut rest = text;
    while let Some(idx) = rest.find("-----BEGIN ") {
        let after = &rest[idx + 11..];
        if let Some(end_idx) = after.find("-----") {
            let header = &after[..end_idx];
            if header.contains("PRIVATE KEY") {
                return true;
            }
            rest = &after[end_idx + 5..];
        } else {
            break;
        }
    }
    false
}

fn classify_secret_token(tok: &str) -> Option<SecretKind> {
    let b = tok.as_bytes();

    // AWS: AKIA[0-9A-Z]{16}
    if tok.len() == 20
        && tok.starts_with("AKIA")
        && b[4..]
            .iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Some(SecretKind::AwsAccessKey);
    }

    // Anthropic: sk-ant-...
    if tok.starts_with("sk-ant-") && tok.len() >= 24 && b[7..].iter().all(is_token_char) {
        return Some(SecretKind::AnthropicKey);
    }

    // Stripe: sk_live_... or rk_live_...
    if (tok.starts_with("sk_live_") || tok.starts_with("rk_live_"))
        && tok.len() >= 24
        && b[8..].iter().all(|c| c.is_ascii_alphanumeric())
    {
        return Some(SecretKind::StripeKey);
    }

    // OpenAI: sk-...
    if tok.starts_with("sk-")
        && !tok.starts_with("sk-ant-")
        && tok.len() >= 23
        && b[3..].iter().all(is_token_char)
    {
        return Some(SecretKind::OpenAiKey);
    }

    // GitHub: gh[pousr]_... or github_pat_...
    if tok.starts_with("github_pat_")
        && tok.len() >= 30
        && b[11..]
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'_')
    {
        return Some(SecretKind::GitHubToken);
    }
    if tok.len() >= 36
        && b[0] == b'g'
        && b[1] == b'h'
        && matches!(b[2], b'p' | b'o' | b'u' | b's' | b'r')
        && b[3] == b'_'
        && b[4..].iter().all(|c| c.is_ascii_alphanumeric())
    {
        return Some(SecretKind::GitHubToken);
    }

    // Google: AIza[0-9A-Za-z_-]{35}
    if tok.len() == 39 && tok.starts_with("AIza") && b[4..].iter().all(is_token_char) {
        return Some(SecretKind::GoogleApiKey);
    }

    // Slack: xox[baprs]-...
    if tok.len() >= 15
        && tok.starts_with("xox")
        && matches!(b[3], b'b' | b'a' | b'p' | b'r' | b's')
        && b[4] == b'-'
        && b[5..]
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'-')
    {
        return Some(SecretKind::SlackToken);
    }

    // 3-part JWT: eyJ...
    if tok.starts_with("eyJ") && is_three_part_jwt(tok) {
        return Some(SecretKind::Jwt);
    }

    None
}

fn is_token_char(c: &u8) -> bool {
    c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-'
}

fn is_three_part_jwt(tok: &str) -> bool {
    let mut parts = tok.split('.');
    let Some(h) = parts.next() else { return false };
    let Some(p) = parts.next() else { return false };
    let Some(s) = parts.next() else { return false };
    if parts.next().is_some() {
        return false;
    }
    h.len() >= 8
        && p.len() >= 8
        && s.len() >= 8
        && h.bytes().all(|c| is_token_char(&c))
        && p.bytes().all(|c| is_token_char(&c))
        && s.bytes().all(|c| is_token_char(&c))
}

/// Scans for a 13–19 digit sequence (allowing spaces or hyphens) that passes the Luhn check.
fn contains_luhn_payment_card(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            // Must not be preceded by an alphanumeric char
            if i > 0 && bytes[i - 1].is_ascii_alphanumeric() {
                i += 1;
                continue;
            }
            let mut digits = [0u8; 20];
            let mut count = 0usize;
            let mut j = i;
            let mut sep_run = 0usize;
            while j < bytes.len() {
                let c = bytes[j];
                if c.is_ascii_digit() {
                    sep_run = 0;
                    if count < digits.len() {
                        digits[count] = c - b'0';
                    }
                    count += 1;
                    j += 1;
                } else if (c == b' ' || c == b'-') && sep_run == 0 {
                    sep_run += 1;
                    j += 1;
                } else {
                    break;
                }
            }
            let followed_by_alnum = j < bytes.len() && bytes[j].is_ascii_alphanumeric();
            if !followed_by_alnum && (13..=19).contains(&count) && luhn_valid(&digits[..count]) {
                return true;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    false
}

/// Standard Luhn checksum validation over decimal digits `0..=9`.
pub fn luhn_valid(digits: &[u8]) -> bool {
    if digits.len() < 13 || digits.len() > 19 {
        return false;
    }
    // Reject all-zero sequences
    if digits.iter().all(|&d| d == 0) {
        return false;
    }
    let mut sum: u32 = 0;
    let mut double = false;
    for &d in digits.iter().rev() {
        if d > 9 {
            return false;
        }
        let mut val = u32::from(d);
        if double {
            val *= 2;
            if val > 9 {
                val -= 9;
            }
        }
        sum += val;
        double = !double;
    }
    sum.is_multiple_of(10)
}

fn mask_secret(raw: &str, kind: SecretKind) -> String {
    let trimmed = raw.trim();
    if kind == SecretKind::PemPrivateKey {
        return "-----BEGIN PRIVATE KEY----- ••••••••".to_string();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "••••••••".to_string();
    }
    let prefix: String = chars[..4].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}••••{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_cloud_and_api_keys() {
        assert_eq!(
            detect_secret("AKIAIOSFODNN7EXAMPLE"),
            Some(SecretKind::AwsAccessKey)
        );
        assert_eq!(
            detect_secret("sk-proj-1234567890abcdef1234567890"),
            Some(SecretKind::OpenAiKey)
        );
        assert_eq!(
            detect_secret("sk-ant-api03-1234567890abcdefghij"),
            Some(SecretKind::AnthropicKey)
        );
        assert_eq!(
            detect_secret("ghp_1234567890abcdefghijklmnopqrstuvwxyz"),
            Some(SecretKind::GitHubToken)
        );
        assert_eq!(
            detect_secret(&format!(
                "{}{}",
                "AIza", "SyDaGmWKa4JsXZ-HjGw7ISLn_3namBGewQe"
            )),
            Some(SecretKind::GoogleApiKey)
        );
        assert_eq!(
            detect_secret("xoxb-123456789012-abcdef"),
            Some(SecretKind::SlackToken)
        );
        assert_eq!(
            detect_secret("sk_live_51H1234567890abcdefgh"),
            Some(SecretKind::StripeKey)
        );
        assert_eq!(
            detect_secret("-----BEGIN RSA PRIVATE KEY-----\nMIIE..."),
            Some(SecretKind::PemPrivateKey)
        );
        assert_eq!(
            detect_secret("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U"),
            Some(SecretKind::Jwt)
        );
    }

    #[test]
    fn detects_luhn_payment_card_and_ignores_invalid() {
        assert_eq!(
            detect_secret("4111-1111-1111-1111"),
            Some(SecretKind::PaymentCard)
        );
        assert_eq!(detect_secret("4111-1111-1111-1112"), None);
        assert_eq!(detect_secret("Order #1234567890"), None);
    }

    #[test]
    fn ephemeral_secret_expires_after_120s() {
        let s = guard_secret("s1".into(), "AKIAIOSFODNN7EXAMPLE", 1_000).unwrap();
        assert_eq!(s.expires_at_ms, 121_000);
        assert!(!s.is_expired(120_999));
        assert!(s.is_expired(121_000));
    }
}
