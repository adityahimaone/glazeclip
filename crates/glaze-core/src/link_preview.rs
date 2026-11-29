//! SSRF-safe public URL validation and pure-Rust HTML `<head>` link metadata parser.

use std::net::{Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};

/// Open Graph / HTML `<head>` metadata extracted from a public web page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkMetadata {
    pub title: Option<String>,
    pub description: Option<String>,
    pub og_image_url: Option<String>,
    pub favicon_url: Option<String>,
}

/// Auth-sensitive query parameter names that must never be fetched automatically.
const SENSITIVE_QUERY_KEYS: &[&str] = &[
    "token",
    "code",
    "password",
    "passwd",
    "pwd",
    "secret",
    "client_secret",
    "key",
    "api_key",
    "apikey",
    "private_key",
    "auth",
    "authorization",
    "auth_token",
    "session",
    "session_id",
    "sessionid",
    "sig",
    "signature",
    "jwt",
    "access_token",
    "refresh_token",
    "id_token",
    "oauth_token",
    "x-amz-signature",
    "x-amz-credential",
    "x-amz-security-token",
];

/// Returns `true` if `url` is safe to fetch for automatic link-preview enrichment.
///
/// Strictly requires:
/// - `https://` scheme (rejects `http://`, `file://`, `ftp://`, `javascript:`, etc.)
/// - No ASCII control characters or whitespace
/// - No `@` userinfo in authority
/// - Public host (rejects `localhost`, `*.local`, `*.localhost`, `*.internal`,
///   single-label hosts, private/loopback/link-local/CGNAT-Tailscale IPv4,
///   loopback/ULA/link-local/mapped-private IPv6, and obfuscated numeric IP literals)
/// - No auth-sensitive query parameter keys (`token`, `code`, `password`, `secret`,
///   `key`, `auth`, `session`, `sig`, `jwt`, `api_key`, `access_token`, etc.)
pub fn is_safe_public_preview_url(url: &str) -> bool {
    if url.is_empty() || url.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return false;
    }

    let Some(rest) = strip_https_prefix(url) else {
        return false;
    };

    // Split authority from path/query/fragment
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    let after_auth = &rest[auth_end..];

    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return false;
    }

    if !is_public_authority(authority) {
        return false;
    }

    // Check query parameters (strip fragment first)
    let without_frag = after_auth.split('#').next().unwrap_or("");
    if let Some((_, query)) = without_frag.split_once('?') {
        for pair in query.split(['&', ';']) {
            if pair.is_empty() {
                continue;
            }
            let raw_key = pair.split('=').next().unwrap_or("");
            let key = raw_key.to_ascii_lowercase();
            if SENSITIVE_QUERY_KEYS.contains(&key.as_str()) {
                return false;
            }
        }
    }

    true
}

fn strip_https_prefix(url: &str) -> Option<&str> {
    let prefix = url.get(..8)?;
    if prefix.eq_ignore_ascii_case("https://") {
        Some(&url[8..])
    } else {
        None
    }
}

fn is_public_authority(authority: &str) -> bool {
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ip_str, tail)) = after_open.split_once(']') else {
            return false;
        };
        if !tail.is_empty() {
            let Some(port_str) = tail.strip_prefix(':') else {
                return false;
            };
            if !is_valid_port(port_str) {
                return false;
            }
        }
        // Reject IPv6 zone identifiers (link-local scoped addresses)
        if ip_str.contains('%') {
            return false;
        }
        let Ok(v6) = ip_str.parse::<Ipv6Addr>() else {
            return false;
        };
        return is_public_ipv6(v6);
    }

    let host = if let Some((h, port_str)) = authority.rsplit_once(':') {
        if h.contains(':') || !is_valid_port(port_str) {
            return false;
        }
        h
    } else {
        authority
    };

    is_public_host(host)
}

fn is_valid_port(port_str: &str) -> bool {
    !port_str.is_empty()
        && port_str.bytes().all(|b| b.is_ascii_digit())
        && port_str.parse::<u16>().is_ok_and(|p| p >= 1)
}

fn is_public_host(raw_host: &str) -> bool {
    if raw_host.is_empty() {
        return false;
    }

    // Allow a single trailing DNS root dot, reject empty or double dots
    let host = raw_host
        .strip_suffix('.')
        .unwrap_or(raw_host)
        .to_ascii_lowercase();
    if host.is_empty() || host.starts_with('.') || host.contains("..") {
        return false;
    }

    // Direct IPv4 check
    if let Ok(v4) = host.parse::<Ipv4Addr>() {
        return is_public_ipv4(v4);
    }

    // Reject obfuscated IPv4 literals (decimal integer, hex 0x..., octal 0177.0.0.1, short 127.1)
    if looks_like_numeric_ip(&host) {
        return false;
    }

    // Must be at least two labels (rejects "localhost", "intranet", etc.)
    if !host.contains('.') {
        return false;
    }

    // Reject reserved local/internal suffixes
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".localdomain")
        || host.ends_with(".internal")
        || host.ends_with(".home.arpa")
        || host.ends_with(".lan")
    {
        return false;
    }

    // Validate DNS labels
    let mut last_label = "";
    for label in host.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return false;
        }
        last_label = label;
    }

    // TLD must be >= 2 chars and either all ASCII alphabetic or valid punycode (`xn--...`)
    last_label.len() >= 2
        && (last_label.bytes().all(|b| b.is_ascii_alphabetic())
            || (last_label.starts_with("xn--") && last_label.len() > 4))
}

fn looks_like_numeric_ip(host: &str) -> bool {
    host.split('.').all(|label| {
        !label.is_empty()
            && (label.bytes().all(|b| b.is_ascii_digit())
                || (label.starts_with("0x")
                    && label.len() > 2
                    && label[2..].bytes().all(|b| b.is_ascii_hexdigit())))
    })
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _d] = ip.octets();
    // 0.0.0.0/8 ("this network")
    if a == 0 {
        return false;
    }
    // 10.0.0.0/8 (RFC 1918)
    if a == 10 {
        return false;
    }
    // 100.64.0.0/10 (CGNAT / Tailscale)
    if a == 100 && (b & 0xc0) == 64 {
        return false;
    }
    // 127.0.0.0/8 (loopback)
    if a == 127 {
        return false;
    }
    // 169.254.0.0/16 (link-local / cloud metadata)
    if a == 169 && b == 254 {
        return false;
    }
    // 172.16.0.0/12 (RFC 1918)
    if a == 172 && (b & 0xf0) == 16 {
        return false;
    }
    // 192.0.0.0/24 (IETF protocol assignments) & 192.0.2.0/24 (TEST-NET-1)
    if a == 192 && b == 0 && (c == 0 || c == 2) {
        return false;
    }
    // 192.168.0.0/16 (RFC 1918)
    if a == 192 && b == 168 {
        return false;
    }
    // 198.18.0.0/15 (benchmarking) & 198.51.100.0/24 (TEST-NET-2)
    if a == 198 && ((b & 0xfe) == 18 || (b == 51 && c == 100)) {
        return false;
    }
    // 203.0.113.0/24 (TEST-NET-3)
    if a == 203 && b == 0 && c == 113 {
        return false;
    }
    // 224.0.0.0/4 multicast, 240.0.0.0/4 reserved, 255.255.255.255 broadcast
    if a >= 224 {
        return false;
    }
    true
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    // IPv4-mapped (::ffff:a.b.c.d)
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_ipv4(v4);
    }
    let segs = ip.segments();
    // Unique Local Addresses fc00::/7
    if (segs[0] & 0xfe00) == 0xfc00 {
        return false;
    }
    // Link-local unicast fe80::/10 and deprecated site-local fec0::/10
    if (segs[0] & 0xffc0) == 0xfe80 || (segs[0] & 0xffc0) == 0xfec0 {
        return false;
    }
    // Documentation 2001:db8::/32
    if segs[0] == 0x2001 && segs[1] == 0x0db8 {
        return false;
    }
    // Deprecated IPv4-compatible ::/96
    if segs[0] == 0 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0 && segs[4] == 0 && segs[5] == 0
    {
        return false;
    }
    // NAT64 well-known prefix 64:ff9b::/96 -> validate embedded IPv4
    if segs[0] == 0x0064
        && segs[1] == 0xff9b
        && segs[2] == 0
        && segs[3] == 0
        && segs[4] == 0
        && segs[5] == 0
    {
        let v4 = Ipv4Addr::new(
            (segs[6] >> 8) as u8,
            (segs[6] & 0xff) as u8,
            (segs[7] >> 8) as u8,
            (segs[7] & 0xff) as u8,
        );
        return is_public_ipv4(v4);
    }
    true
}

/// Pure-Rust case-insensitive HTML `<head>` metadata parser.
///
/// Extracts Open Graph / Twitter Card / standard HTML title, description, `og:image`,
/// and favicon link, decoding HTML entities, resolving relative URLs against `page_url`,
/// and applying deterministic fallbacks for GitHub repos, YouTube videos, and `/favicon.ico`.
pub fn parse_html_metadata(html: &str, page_url: &str) -> LinkMetadata {
    let head_slice = extract_head_region(html);
    let cleaned = strip_html_comments(head_slice);

    let mut og_title: Option<String> = None;
    let mut twitter_title: Option<String> = None;
    let mut doc_title: Option<String> = None;

    let mut og_description: Option<String> = None;
    let mut twitter_description: Option<String> = None;
    let mut meta_description: Option<String> = None;

    let mut og_image: Option<String> = None;
    let mut og_image_secure: Option<String> = None;
    let mut twitter_image: Option<String> = None;

    let mut icon_primary: Option<String> = None;
    let mut icon_apple: Option<String> = None;
    let mut icon_svg: Option<String> = None;

    let bytes = cleaned.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }

        let Some(tag_end) = find_tag_end(&cleaned, i) else {
            break;
        };

        let tag_inner = cleaned[i + 1..tag_end].trim();
        if tag_inner.is_empty() || tag_inner.starts_with('/') || tag_inner.starts_with('!') {
            i = tag_end + 1;
            continue;
        }

        let (tag_name, attr_str) = split_tag_name(tag_inner);

        if tag_name.eq_ignore_ascii_case("title") {
            let content_start = tag_end + 1;
            if let Some(close_rel) =
                find_ascii_case_insensitive(&cleaned[content_start..], "</title")
            {
                let raw_title = &cleaned[content_start..content_start + close_rel];
                if doc_title.is_none() {
                    doc_title = clean_text(raw_title);
                }
                let after_close = content_start + close_rel;
                i = find_tag_end(&cleaned, after_close)
                    .map(|p| p + 1)
                    .unwrap_or(len);
                continue;
            }
        } else if tag_name.eq_ignore_ascii_case("meta") {
            let attrs = parse_attributes(attr_str);
            if let Some(content) = get_attr(&attrs, "content") {
                for key in [get_attr(&attrs, "property"), get_attr(&attrs, "name")]
                    .into_iter()
                    .flatten()
                {
                    let key_lc = key.trim().to_ascii_lowercase();
                    match key_lc.as_str() {
                        "og:title" if og_title.is_none() => {
                            og_title = clean_text(content);
                        }
                        "twitter:title" if twitter_title.is_none() => {
                            twitter_title = clean_text(content);
                        }
                        "og:description" if og_description.is_none() => {
                            og_description = clean_text(content);
                        }
                        "twitter:description" if twitter_description.is_none() => {
                            twitter_description = clean_text(content);
                        }
                        "description" if meta_description.is_none() => {
                            meta_description = clean_text(content);
                        }
                        "og:image:secure_url" if og_image_secure.is_none() => {
                            og_image_secure = resolve_url(page_url, content);
                        }
                        "og:image" | "og:image:url" if og_image.is_none() => {
                            og_image = resolve_url(page_url, content);
                        }
                        "twitter:image" | "twitter:image:src" if twitter_image.is_none() => {
                            twitter_image = resolve_url(page_url, content);
                        }
                        _ => {}
                    }
                }
            }
        } else if tag_name.eq_ignore_ascii_case("link") {
            let attrs = parse_attributes(attr_str);
            if let (Some(rel), Some(href)) = (get_attr(&attrs, "rel"), get_attr(&attrs, "href")) {
                let rel_tokens: Vec<String> = rel
                    .split_whitespace()
                    .map(|t| t.to_ascii_lowercase())
                    .collect();
                let is_icon = rel_tokens.iter().any(|t| t == "icon");
                let is_apple_icon = rel_tokens
                    .iter()
                    .any(|t| t == "apple-touch-icon" || t == "apple-touch-icon-precomposed");

                if is_icon || is_apple_icon {
                    if let Some(resolved) = resolve_url(page_url, href) {
                        let is_svg = is_svg_icon_hint(&resolved, get_attr(&attrs, "type"));
                        if is_icon {
                            if is_svg {
                                if icon_svg.is_none() {
                                    icon_svg = Some(resolved);
                                }
                            } else if icon_primary.is_none() {
                                icon_primary = Some(resolved);
                            }
                        } else if is_apple_icon && icon_apple.is_none() {
                            icon_apple = Some(resolved);
                        }
                    }
                }
            }
        }

        i = tag_end + 1;
    }

    let resolved_og_image = match (og_image, og_image_secure) {
        (Some(img), Some(secure)) if !img.to_ascii_lowercase().starts_with("https://") => {
            Some(secure)
        }
        (Some(img), _) => Some(img),
        (None, Some(secure)) => Some(secure),
        (None, None) => None,
    }
    .or(twitter_image)
    .or_else(|| deterministic_og_image_url(page_url));

    let resolved_favicon = icon_primary
        .or(icon_apple)
        .or(icon_svg)
        .or_else(|| default_favicon_url(page_url));

    LinkMetadata {
        title: og_title.or(twitter_title).or(doc_title),
        description: og_description.or(twitter_description).or(meta_description),
        og_image_url: resolved_og_image,
        favicon_url: resolved_favicon,
    }
}

fn is_svg_icon_hint(url: &str, mime_type: Option<&str>) -> bool {
    if mime_type.is_some_and(|t| t.to_ascii_lowercase().contains("svg")) {
        return true;
    }
    let path_only = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .to_ascii_lowercase();
    path_only.ends_with(".svg")
}

/// Returns the default `https://<host>/favicon.ico` fallback URL for a page URL.
pub fn default_favicon_url(page_url: &str) -> Option<String> {
    let (scheme, authority, _path) = parse_base_url(page_url)?;
    if !(scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")) {
        return None;
    }
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    Some(format!("https://{authority}/favicon.ico"))
}

/// Reserved top-level GitHub paths that are not repository owners.
const GITHUB_RESERVED_OWNERS: &[&str] = &[
    "about",
    "account",
    "apps",
    "codespaces",
    "collections",
    "contact",
    "customer-stories",
    "dashboard",
    "enterprise",
    "events",
    "explore",
    "features",
    "gist",
    "issues",
    "join",
    "login",
    "logout",
    "marketplace",
    "new",
    "notifications",
    "organizations",
    "orgs",
    "pricing",
    "pulls",
    "search",
    "security",
    "sessions",
    "settings",
    "signup",
    "site",
    "sponsors",
    "stars",
    "team",
    "topics",
    "trending",
    "users",
    "watching",
];

/// Returns a deterministic public Open Graph image URL for well-known sites when HTML
/// metadata is absent or unavailable:
/// - GitHub repo (`https://github.com/<owner>/<repo>`) -> `https://opengraph.githubassets.com/1/<owner>/<repo>`
/// - YouTube video (`https://www.youtube.com/watch?v=<id>` or `https://youtu.be/<id>`) -> `https://i.ytimg.com/vi/<id>/hqdefault.jpg`
pub fn deterministic_og_image_url(page_url: &str) -> Option<String> {
    let (scheme, authority, path) = parse_base_url(page_url)?;
    if !(scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")) {
        return None;
    }
    let host = authority
        .split(':')
        .next()
        .unwrap_or(authority)
        .to_ascii_lowercase();

    // GitHub repository: https://github.com/<owner>/<repo>
    if host == "github.com" || host == "www.github.com" {
        let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        if segments.len() == 2 {
            let owner = segments[0];
            let raw_repo = segments[1];
            let repo = raw_repo.strip_suffix(".git").unwrap_or(raw_repo);
            let owner_lc = owner.to_ascii_lowercase();
            if is_clean_github_segment(owner)
                && is_clean_github_segment(repo)
                && !GITHUB_RESERVED_OWNERS.contains(&owner_lc.as_str())
            {
                return Some(format!(
                    "https://opengraph.githubassets.com/1/{owner}/{repo}"
                ));
            }
        }
        return None;
    }

    // YouTube short link: https://youtu.be/<11-char-id>
    if host == "youtu.be" || host == "www.youtu.be" {
        let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        if segments.len() == 1 && is_valid_youtube_video_id(segments[0]) {
            return Some(format!(
                "https://i.ytimg.com/vi/{}/hqdefault.jpg",
                segments[0]
            ));
        }
        return None;
    }

    // YouTube watch / shorts / live / embed link
    if host == "youtube.com"
        || host == "www.youtube.com"
        || host == "m.youtube.com"
        || host == "music.youtube.com"
    {
        let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        if segments.as_slice() == ["watch"] {
            let without_frag = page_url.split('#').next().unwrap_or(page_url);
            if let Some((_, query)) = without_frag.split_once('?') {
                for pair in query.split('&') {
                    if let Some((k, v)) = pair.split_once('=') {
                        if k == "v" && is_valid_youtube_video_id(v) {
                            return Some(format!("https://i.ytimg.com/vi/{v}/hqdefault.jpg"));
                        }
                    }
                }
            }
        } else if segments.len() == 2
            && matches!(segments[0], "shorts" | "embed" | "live")
            && is_valid_youtube_video_id(segments[1])
        {
            return Some(format!(
                "https://i.ytimg.com/vi/{}/hqdefault.jpg",
                segments[1]
            ));
        }
    }

    None
}

fn is_clean_github_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn is_valid_youtube_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn extract_head_region(html: &str) -> &str {
    // Cap scan window to 512 KiB on UTF-8 char boundary (matches HTML_MAX_BYTES)
    let max_scan = floor_char_boundary(html, html.len().min(512 * 1024));
    let window = &html[..max_scan];

    let start = find_ascii_case_insensitive(window, "<head")
        .and_then(|pos| find_tag_end(window, pos).map(|end| end + 1))
        .unwrap_or(0);

    let after_start = &window[start..];
    if let Some(end_rel) = find_ascii_case_insensitive(after_start, "</head") {
        return &after_start[..end_rel];
    }
    if let Some(body_rel) = find_ascii_case_insensitive(after_start, "<body") {
        return &after_start[..body_rel];
    }
    after_start
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn strip_html_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        if let Some(end) = after.find("-->") {
            rest = &after[end + 3..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || n.len() > h.len() {
        return None;
    }
    for i in 0..=(h.len() - n.len()) {
        if h[i..i + n.len()].eq_ignore_ascii_case(n) {
            return Some(i);
        }
    }
    None
}

fn find_tag_end(s: &str, start: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = start + 1;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => match b {
                b'"' | b'\'' => quote = Some(b),
                b'>' => return Some(i),
                _ => {}
            },
        }
        i += 1;
    }
    None
}

fn split_tag_name(tag_inner: &str) -> (&str, &str) {
    let end = tag_inner
        .find(|c: char| c.is_ascii_whitespace() || c == '/')
        .unwrap_or(tag_inner.len());
    (&tag_inner[..end], &tag_inner[end..])
}

fn parse_attributes(input: &str) -> Vec<(&str, &str)> {
    let mut attrs = Vec::new();
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        // Skip whitespace and trailing self-closing slash
        while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= len {
            break;
        }

        let name_start = i;
        while i < len
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
            && bytes[i] != b'>'
        {
            i += 1;
        }
        let name = &input[name_start..i];
        if name.is_empty() {
            i += 1;
            continue;
        }

        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }

        if i < len && bytes[i] == b'=' {
            i += 1;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= len {
                attrs.push((name, ""));
                break;
            }
            let val = if bytes[i] == b'"' || bytes[i] == b'\'' {
                let q = bytes[i];
                i += 1;
                let val_start = i;
                while i < len && bytes[i] != q {
                    i += 1;
                }
                let slice = &input[val_start..i];
                if i < len {
                    i += 1;
                }
                slice
            } else {
                let val_start = i;
                while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                &input[val_start..i]
            };
            attrs.push((name, val));
        } else {
            attrs.push((name, ""));
        }
    }

    attrs
}

fn get_attr<'a>(attrs: &[(&'a str, &'a str)], target: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(target))
        .map(|(_, v)| *v)
}

fn clean_text(raw: &str) -> Option<String> {
    let decoded = decode_html_entities(raw);
    let mut collapsed = String::with_capacity(decoded.len());
    let mut prev_ws = true;
    for ch in decoded.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                collapsed.push(' ');
                prev_ws = true;
            }
        } else {
            collapsed.push(ch);
            prev_ws = false;
        }
    }
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }

    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];

        if let Some(semi) = after_amp.find(';') {
            let entity = &after_amp[..semi];
            if entity.len() <= 12 {
                if let Some(decoded) = decode_single_entity(entity) {
                    out.push(decoded);
                    rest = &after_amp[semi + 1..];
                    continue;
                }
            }
        }

        out.push('&');
        rest = after_amp;
    }
    out.push_str(rest);
    out
}

fn decode_single_entity(entity: &str) -> Option<char> {
    if entity.eq_ignore_ascii_case("amp") {
        return Some('&');
    }
    if entity.eq_ignore_ascii_case("quot") {
        return Some('"');
    }
    if entity.eq_ignore_ascii_case("apos") {
        return Some('\'');
    }
    if entity.eq_ignore_ascii_case("lt") {
        return Some('<');
    }
    if entity.eq_ignore_ascii_case("gt") {
        return Some('>');
    }
    if entity.eq_ignore_ascii_case("nbsp") {
        return Some(' ');
    }
    let num = entity.strip_prefix('#')?;
    let code = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
        u32::from_str_radix(hex, 16).ok()?
    } else {
        num.parse::<u32>().ok()?
    };
    if code == 0 {
        return None;
    }
    char::from_u32(code)
}

fn resolve_url(page_url: &str, raw_href: &str) -> Option<String> {
    let decoded = decode_html_entities(raw_href);
    let href = decoded.trim();
    if href.is_empty() {
        return None;
    }

    let lower = href.to_ascii_lowercase();
    if lower.starts_with("data:")
        || lower.starts_with("javascript:")
        || lower.starts_with("mailto:")
        || lower.starts_with('#')
    {
        return None;
    }

    if lower.starts_with("https://") || lower.starts_with("http://") {
        return Some(href.to_string());
    }

    let (scheme, authority, path) = parse_base_url(page_url)?;

    if href.starts_with("//") {
        return Some(format!("{scheme}:{href}"));
    }

    if href.starts_with('/') {
        return Some(format!("{scheme}://{authority}{href}"));
    }

    // Relative path: resolve against directory of base URL's path
    let base_dir = match path.rfind('/') {
        Some(idx) => &path[..=idx],
        None => "/",
    };

    let (href_path, href_suffix) = match href.find(['?', '#']) {
        Some(idx) => (&href[..idx], &href[idx..]),
        None => (href, ""),
    };

    let combined = format!("{base_dir}{href_path}");
    let normalized = normalize_path(&combined);
    Some(format!("{scheme}://{authority}{normalized}{href_suffix}"))
}

fn parse_base_url(url: &str) -> Option<(&str, &str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let without_frag = rest.split('#').next().unwrap_or(rest);
    let without_query = without_frag.split('?').next().unwrap_or(without_frag);
    let (authority, path) = match without_query.find('/') {
        Some(idx) => (&without_query[..idx], &without_query[idx..]),
        None => (without_query, "/"),
    };
    if authority.is_empty() {
        return None;
    }
    Some((scheme, authority, path))
}

fn normalize_path(path: &str) -> String {
    let mut stack: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    format!("/{}", stack.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_safe_public_https_urls() {
        assert!(is_safe_public_preview_url(
            "https://github.com/rust-lang/rust"
        ));
        assert!(is_safe_public_preview_url(
            "https://docs.rs/rusqlite/latest?q=fts5"
        ));
        assert!(is_safe_public_preview_url(
            "https://medium.com/@author/kinetic-prism"
        ));
        assert!(is_safe_public_preview_url(
            "https://example.com:8443/article?page=2&keyword=rust"
        ));
        assert!(is_safe_public_preview_url("https://1.1.1.1/dns"));
        assert!(is_safe_public_preview_url(
            "https://[2606:4700:4700::1111]/"
        ));
    }

    #[test]
    fn rejects_non_https_and_malformed_urls() {
        assert!(!is_safe_public_preview_url(""));
        assert!(!is_safe_public_preview_url("http://example.com/"));
        assert!(!is_safe_public_preview_url("ftp://example.com/file"));
        assert!(!is_safe_public_preview_url("file:///etc/passwd"));
        assert!(!is_safe_public_preview_url("javascript:alert(1)"));
        assert!(!is_safe_public_preview_url("https://example.com/a b"));
        assert!(!is_safe_public_preview_url(
            "https://example.com/\r\nX-Evil: 1"
        ));
    }

    #[test]
    fn rejects_localhost_private_and_tailscale_hosts() {
        assert!(!is_safe_public_preview_url("https://localhost/admin"));
        assert!(!is_safe_public_preview_url("https://app.localhost/"));
        assert!(!is_safe_public_preview_url("https://macbook.local/"));
        assert!(!is_safe_public_preview_url("https://api.internal/v1"));
        assert!(!is_safe_public_preview_url("https://intranet/docs"));

        // IPv4 private, loopback, link-local, CGNAT/Tailscale, obfuscated
        assert!(!is_safe_public_preview_url("https://127.0.0.1/"));
        assert!(!is_safe_public_preview_url("https://127.255.0.1:8080/"));
        assert!(!is_safe_public_preview_url("https://10.0.0.1/"));
        assert!(!is_safe_public_preview_url("https://172.16.0.1/"));
        assert!(!is_safe_public_preview_url("https://172.31.255.254/"));
        assert!(!is_safe_public_preview_url("https://192.168.1.1/"));
        assert!(!is_safe_public_preview_url(
            "https://169.254.169.254/latest/meta-data"
        ));
        assert!(!is_safe_public_preview_url("https://100.64.0.1/"));
        assert!(!is_safe_public_preview_url("https://100.100.100.100/"));
        assert!(!is_safe_public_preview_url("https://100.127.255.254/"));
        assert!(!is_safe_public_preview_url("https://2130706433/"));
        assert!(!is_safe_public_preview_url("https://0x7f000001/"));
        assert!(!is_safe_public_preview_url("https://0177.0.0.1/"));

        // Public adjacent to CGNAT/RFC1918 still allowed
        assert!(is_safe_public_preview_url("https://172.15.0.1/"));
        assert!(is_safe_public_preview_url("https://172.32.0.1/"));
        assert!(is_safe_public_preview_url("https://100.63.0.1/"));
        assert!(is_safe_public_preview_url("https://100.128.0.1/"));

        // IPv6 loopback, ULA, link-local, IPv4-mapped private
        assert!(!is_safe_public_preview_url("https://[::1]/"));
        assert!(!is_safe_public_preview_url("https://[fc00::1]/"));
        assert!(!is_safe_public_preview_url("https://[fd12:3456:789a::1]/"));
        assert!(!is_safe_public_preview_url("https://[fe80::1]/"));
        assert!(!is_safe_public_preview_url("https://[::ffff:127.0.0.1]/"));
        assert!(!is_safe_public_preview_url(
            "https://[::ffff:192.168.1.10]/"
        ));
    }

    #[test]
    fn rejects_userinfo_and_sensitive_query_params() {
        assert!(!is_safe_public_preview_url(
            "https://user:pass@example.com/"
        ));
        assert!(!is_safe_public_preview_url(
            "https://example.com@127.0.0.1/"
        ));

        for key in [
            "token",
            "code",
            "password",
            "secret",
            "key",
            "auth",
            "session",
            "sig",
            "jwt",
            "api_key",
            "access_token",
            "TOKEN",
            "Access_Token",
        ] {
            let url = format!("https://example.com/callback?foo=bar&{key}=abc123");
            assert!(
                !is_safe_public_preview_url(&url),
                "expected rejection for key={key}"
            );
        }
    }

    #[test]
    fn parses_open_graph_entities_and_relative_urls() {
        let html = r#"
        <!doctype html>
        <HTML>
          <HEAD>
            <!-- <meta property="og:title" content="Ignored Comment Title"> -->
            <TITLE>Fallback &amp; Title</TITLE>
            <META PROPERTY="og:title" CONTENT="GlazeClip &mdash; &quot;Kinetic&quot; &amp; Prism&#39;s Edge &lt;v0.4&gt;">
            <meta name='description' content='  Fast   native\n clipboard  '>
            <meta property="og:description" content="Zero-lag &amp; local-first clipboard manager.">
            <meta property="og:image" content="/assets/og-card.png?v=4&amp;fmt=webp">
            <link rel="shortcut icon" href="../icons/favicon.svg">
          </HEAD>
          <body><h1>Hello</h1></body>
        </HTML>
        "#;

        let meta = parse_html_metadata(html, "https://glazeclip.app/docs/guide/index.html");
        assert_eq!(
            meta.title.as_deref(),
            Some("GlazeClip &mdash; \"Kinetic\" & Prism's Edge <v0.4>")
        );
        assert_eq!(
            meta.description.as_deref(),
            Some("Zero-lag & local-first clipboard manager.")
        );
        assert_eq!(
            meta.og_image_url.as_deref(),
            Some("https://glazeclip.app/assets/og-card.png?v=4&fmt=webp")
        );
        assert_eq!(
            meta.favicon_url.as_deref(),
            Some("https://glazeclip.app/docs/icons/favicon.svg")
        );
    }

    #[test]
    fn parses_fallback_title_twitter_and_protocol_relative_urls() {
        let html = r#"
        <html><head>
          <title>  Rust &amp;lt;Systems&amp;gt;  </title>
          <meta name="description" content="Pure Rust &amp; fast.">
          <meta name="twitter:image" content="//cdn.example.com/hero.jpg">
          <link rel="apple-touch-icon" href="touch.png">
        </head></html>
        "#;

        let meta = parse_html_metadata(html, "https://example.com/blog/post.html");
        assert_eq!(meta.title.as_deref(), Some("Rust &lt;Systems&gt;"));
        assert_eq!(meta.description.as_deref(), Some("Pure Rust & fast."));
        assert_eq!(
            meta.og_image_url.as_deref(),
            Some("https://cdn.example.com/hero.jpg")
        );
        assert_eq!(
            meta.favicon_url.as_deref(),
            Some("https://example.com/blog/touch.png")
        );
    }

    #[test]
    fn deterministic_github_repo_og_fallback_and_reserved_paths() {
        let meta = parse_html_metadata(
            "<html><head><title>rust-lang/rust</title></head></html>",
            "https://github.com/rust-lang/rust",
        );
        assert_eq!(
            meta.og_image_url.as_deref(),
            Some("https://opengraph.githubassets.com/1/rust-lang/rust")
        );
        assert_eq!(
            meta.favicon_url.as_deref(),
            Some("https://github.com/favicon.ico")
        );

        // Trailing slash and query params still resolve cleanly
        assert_eq!(
            deterministic_og_image_url("https://github.com/tokio-rs/tokio/?tab=readme-ov-file"),
            Some("https://opengraph.githubassets.com/1/tokio-rs/tokio".to_string())
        );

        // Reserved GitHub paths must NOT generate repo OG URLs
        for reserved in [
            "https://github.com/settings/profile",
            "https://github.com/notifications/beta",
            "https://github.com/login/oauth",
            "https://github.com/explore/rust",
            "https://github.com/topics/clipboard",
            "https://github.com/marketplace/actions",
            "https://github.com/orgs/rust-lang",
            "https://github.com/search/advanced",
            "https://github.com/rust-lang",
            "https://github.com/rust-lang/rust/issues/42",
        ] {
            assert_eq!(
                deterministic_og_image_url(reserved),
                None,
                "expected None for {reserved}"
            );
        }
    }

    #[test]
    fn deterministic_youtube_video_fallback() {
        let meta_watch = parse_html_metadata(
            "<html><head><title>Demo</title></head></html>",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42s",
        );
        assert_eq!(
            meta_watch.og_image_url.as_deref(),
            Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg")
        );
        assert_eq!(
            meta_watch.favicon_url.as_deref(),
            Some("https://www.youtube.com/favicon.ico")
        );

        assert_eq!(
            deterministic_og_image_url("https://youtu.be/abcDEF_12-9?si=xyz"),
            Some("https://i.ytimg.com/vi/abcDEF_12-9/hqdefault.jpg".to_string())
        );
        assert_eq!(
            deterministic_og_image_url("https://www.youtube.com/shorts/abcDEF_12-9"),
            Some("https://i.ytimg.com/vi/abcDEF_12-9/hqdefault.jpg".to_string())
        );
        // Invalid IDs (wrong length or bad chars) rejected
        assert_eq!(deterministic_og_image_url("https://youtu.be/shortid"), None);
        assert_eq!(
            deterministic_og_image_url("https://www.youtube.com/watch?v=bad!id!1234"),
            None
        );
    }

    #[test]
    fn parses_single_quoted_multiline_tags_entities_and_favicon_fallback() {
        let html = r#"<!doctype html>
        <html>
          <head>
            <meta
              property='og:title'
              content='It&#x27;s &quot;Crystal&quot;&nbsp;&amp;&nbsp;Fast &#8212; &lt;2ms&gt;'
            />
            <meta
              name='twitter:description'
              content='Native &#39;zero-waste&#39; dock'
            />
            <meta property='og:image' content='http://cdn.example.com/insecure.png' />
            <meta property='og:image:secure_url' content='https://cdn.example.com/secure.png' />
            <meta name='twitter:image:src' content='https://cdn.example.com/tw.png' />
          </head>
        </html>"#;

        let meta = parse_html_metadata(html, "https://docs.example.org/v0.4.1/guide");
        assert_eq!(
            meta.title.as_deref(),
            Some("It's \"Crystal\" & Fast \u{2014} <2ms>")
        );
        assert_eq!(
            meta.description.as_deref(),
            Some("Native 'zero-waste' dock")
        );
        // Prefers HTTPS og:image:secure_url over insecure http:// og:image
        assert_eq!(
            meta.og_image_url.as_deref(),
            Some("https://cdn.example.com/secure.png")
        );
        // No <link rel="icon"> tag -> falls back to https://<host>/favicon.ico
        assert_eq!(
            meta.favicon_url.as_deref(),
            Some("https://docs.example.org/favicon.ico")
        );
    }

    #[test]
    fn prefers_raster_icon_over_svg_when_both_present() {
        let html = r#"<html><head>
            <link rel="icon" type="image/svg+xml" href="https://github.githubassets.com/favicons/favicon.svg" />
            <link rel="alternate icon" type="image/png" href="https://github.githubassets.com/favicons/favicon.png" />
        </head></html>"#;
        let meta = parse_html_metadata(html, "https://github.com/rust-lang/rust");
        assert_eq!(
            meta.favicon_url.as_deref(),
            Some("https://github.githubassets.com/favicons/favicon.png")
        );
    }
}
