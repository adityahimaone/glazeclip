//! Background SSRF-safe link preview fetcher (`og:title`, `og:description`, `og:image`, favicon).
//!
//! Spawns a single parked worker thread blocked on `mpsc::Receiver::recv()` so idle CPU usage
//! is strictly 0%. Every URL (page, Open Graph image, and favicon) is validated via
//! `glaze_core::link_preview::is_safe_public_preview_url` before any network request is made
//! (ADR-030).

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use glaze_core::link_preview::{
    default_favicon_url, deterministic_og_image_url, is_safe_public_preview_url,
    parse_html_metadata, LinkMetadata,
};
use glaze_updater::HttpTransport;

/// Maximum HTML prefix bytes fetched for `<head>` metadata extraction (512 KiB).
pub const HTML_MAX_BYTES: usize = 524_288;
/// HTTP timeout for fetching page HTML.
pub const HTML_TIMEOUT: Duration = Duration::from_secs(6);

/// Maximum bytes fetched for an Open Graph preview image (2 MiB).
pub const OG_IMAGE_MAX_BYTES: usize = 2 * 1024 * 1024;
/// HTTP timeout for fetching an Open Graph preview image.
pub const OG_IMAGE_TIMEOUT: Duration = Duration::from_secs(7);

/// Maximum bytes fetched for a site favicon (128 KiB).
pub const FAVICON_MAX_BYTES: usize = 131_072;
/// HTTP timeout for fetching a site favicon.
pub const FAVICON_TIMEOUT: Duration = Duration::from_secs(3);

/// Queued link-enrichment job produced when a safe public HTTPS clip is ingested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkFetchJob {
    pub clip_id: String,
    pub content_hash: String,
    pub url: String,
}

/// Extracted link preview metadata and locally cached thumbnail/favicon paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkFetchResult {
    pub clip_id: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub og_thumb_path: Option<String>,
    pub favicon_path: Option<String>,
}

/// Asynchronous link preview fetcher backed by a single parked worker thread (0% idle CPU).
pub struct LinkPreviewFetcher {
    job_tx: Sender<LinkFetchJob>,
    result_rx: Receiver<LinkFetchResult>,
}

impl LinkPreviewFetcher {
    /// Creates a new `LinkPreviewFetcher` spawning one parked worker thread that blocks on
    /// `rx.recv()` until jobs arrive.
    pub fn new(transport: Box<dyn HttpTransport>, thumbs_dir: PathBuf) -> Self {
        let (job_tx, job_rx) = mpsc::channel::<LinkFetchJob>();
        let (result_tx, result_rx) = mpsc::channel::<LinkFetchResult>();

        let _ = thread::Builder::new()
            .name("glaze-link-fetcher".to_string())
            .spawn(move || {
                while let Ok(job) = job_rx.recv() {
                    if let Some(result) = process_job(&*transport, &thumbs_dir, &job) {
                        if result_tx.send(result).is_err() {
                            break;
                        }
                    }
                }
            });

        Self { job_tx, result_rx }
    }

    /// Enqueues a single link preview fetch job without blocking.
    pub fn enqueue(&self, job: LinkFetchJob) {
        let _ = self.job_tx.send(job);
    }

    /// Enqueues a batch of link preview fetch jobs without blocking.
    pub fn enqueue_all(&self, jobs: impl IntoIterator<Item = LinkFetchJob>) {
        for job in jobs {
            let _ = self.job_tx.send(job);
        }
    }

    /// Polls for a completed `LinkFetchResult` without blocking.
    pub fn poll_result(&self) -> Option<LinkFetchResult> {
        self.result_rx.try_recv().ok()
    }
}

fn process_job(
    transport: &dyn HttpTransport,
    thumbs_dir: &Path,
    job: &LinkFetchJob,
) -> Option<LinkFetchResult> {
    if !is_safe_public_preview_url(&job.url) {
        return None;
    }

    let meta = match transport.get_bytes_prefix(&job.url, HTML_TIMEOUT, HTML_MAX_BYTES) {
        Ok((status, body)) if (200..300).contains(&status) => {
            let html = String::from_utf8_lossy(&body);
            parse_html_metadata(&html, &job.url)
        }
        _ => {
            // Even when HTML fetch fails (non-2xx / timeout / bot wall), still attempt
            // deterministic OG image + favicon fallback for known public GitHub/YouTube URLs.
            let og_image_url = deterministic_og_image_url(&job.url)?;
            LinkMetadata {
                title: None,
                description: None,
                og_image_url: Some(og_image_url),
                favicon_url: default_favicon_url(&job.url),
            }
        }
    };

    let safe_hash = sanitize_hash_for_filename(&job.content_hash);

    let og_thumb_path = meta
        .og_image_url
        .as_deref()
        .filter(|u| is_safe_public_preview_url(u))
        .and_then(|u| {
            download_and_save_asset(
                transport,
                u,
                OG_IMAGE_TIMEOUT,
                OG_IMAGE_MAX_BYTES,
                thumbs_dir,
                &format!("{safe_hash}_og"),
                detect_image_extension,
            )
        });

    let favicon_path = meta
        .favicon_url
        .as_deref()
        .filter(|u| is_safe_public_preview_url(u))
        .and_then(|u| {
            download_and_save_asset(
                transport,
                u,
                FAVICON_TIMEOUT,
                FAVICON_MAX_BYTES,
                thumbs_dir,
                &format!("{safe_hash}_fav"),
                detect_favicon_extension,
            )
        });

    if meta.title.is_none()
        && meta.description.is_none()
        && og_thumb_path.is_none()
        && favicon_path.is_none()
    {
        return None;
    }

    Some(LinkFetchResult {
        clip_id: job.clip_id.clone(),
        title: meta.title,
        description: meta.description,
        og_thumb_path,
        favicon_path,
    })
}

fn download_and_save_asset(
    transport: &dyn HttpTransport,
    url: &str,
    timeout: Duration,
    max_bytes: usize,
    thumbs_dir: &Path,
    stem: &str,
    detect_ext: fn(&[u8]) -> Option<&'static str>,
) -> Option<String> {
    let (status, bytes) = transport.get_bytes(url, timeout, max_bytes).ok()?;
    if !(200..300).contains(&status) {
        return None;
    }
    let ext = detect_ext(&bytes)?;
    std::fs::create_dir_all(thumbs_dir).ok()?;

    let final_path = thumbs_dir.join(format!("{stem}.{ext}"));
    let tmp_path = thumbs_dir.join(format!("{stem}.{ext}.part"));
    std::fs::write(&tmp_path, &bytes).ok()?;
    if std::fs::rename(&tmp_path, &final_path).is_err() {
        let _ = std::fs::remove_file(&tmp_path);
        return None;
    }
    Some(final_path.to_string_lossy().into_owned())
}

/// Detects PNG, JPEG, GIF, or WebP magic bytes and returns the canonical file extension.
pub fn detect_image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        Some("jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// Detects PNG, JPEG, GIF, WebP, or ICO magic bytes for site favicons.
pub fn detect_favicon_extension(bytes: &[u8]) -> Option<&'static str> {
    if let Some(ext) = detect_image_extension(bytes) {
        return Some(ext);
    }
    if bytes.len() >= 4 && bytes[0..4] == [0x00, 0x00, 0x01, 0x00] {
        Some("ico")
    } else {
        None
    }
}

fn sanitize_hash_for_filename(hash: &str) -> String {
    let cleaned: String = hash
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "link".to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::*;

    struct MockHttpTransport {
        responses: HashMap<String, (u16, Vec<u8>)>,
        call_count: Arc<AtomicUsize>,
    }

    impl HttpTransport for MockHttpTransport {
        fn get_bytes(
            &self,
            url: &str,
            _timeout: Duration,
            max_bytes: usize,
        ) -> Result<(u16, Vec<u8>), String> {
            self.call_count.fetch_add(1, Ordering::SeqCst);
            let (status, body) = self
                .responses
                .get(url)
                .ok_or_else(|| format!("mock 404: {url}"))?;
            if body.len() > max_bytes {
                return Err(format!("response exceeds max_bytes ({max_bytes})"));
            }
            Ok((*status, body.clone()))
        }

        fn get_bytes_prefix(
            &self,
            url: &str,
            _timeout: Duration,
            max_bytes: usize,
        ) -> Result<(u16, Vec<u8>), String> {
            self.call_count.fetch_add(1, Ordering::SeqCst);
            let (status, body) = self
                .responses
                .get(url)
                .ok_or_else(|| format!("mock 404: {url}"))?;
            let end = body.len().min(max_bytes);
            Ok((*status, body[..end].to_vec()))
        }
    }

    fn wait_for_result(fetcher: &LinkPreviewFetcher, timeout: Duration) -> Option<LinkFetchResult> {
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            if let Some(res) = fetcher.poll_result() {
                return Some(res);
            }
            thread::sleep(Duration::from_millis(5));
        }
        None
    }

    #[test]
    fn detects_magic_bytes_and_rejects_non_images() {
        assert_eq!(
            detect_image_extension(b"\x89PNG\r\n\x1a\nrest"),
            Some("png")
        );
        assert_eq!(
            detect_image_extension(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some("jpg")
        );
        assert_eq!(detect_image_extension(b"GIF89a..."), Some("gif"));
        assert_eq!(detect_image_extension(b"RIFF1234WEBPdata"), Some("webp"));
        assert_eq!(detect_image_extension(b"<html>not image</html>"), None);
        assert_eq!(
            detect_favicon_extension(&[0x00, 0x00, 0x01, 0x00, 0x01, 0x00]),
            Some("ico")
        );
    }

    #[test]
    fn fetches_public_https_metadata_and_images_while_blocking_unsafe_urls() {
        let thumbs_dir = std::env::temp_dir().join(format!(
            "glazeclip_link_fetcher_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&thumbs_dir);

        let page_url = "https://glazeclip.dev/kinetic-prism";
        let og_url = "https://glazeclip.dev/media/prism-og.png";
        let fav_url = "https://glazeclip.dev/favicon.webp";

        let html = format!(
            r#"<!doctype html>
            <html>
              <head>
                <meta property="og:title" content="GlazeClip Kinetic Prism" />
                <meta property="og:description" content="Fluid clipboard craft &amp; tactile speed." />
                <meta property="og:image" content="/media/prism-og.png" />
                <link rel="icon" href="{fav_url}" />
              </head>
              <body>hello</body>
            </html>"#
        );

        let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRfake_png_payload".to_vec();
        let webp_bytes = b"RIFF\x10\x00\x00\x00WEBPfake_webp_icon".to_vec();

        let mut responses = HashMap::new();
        responses.insert(page_url.to_string(), (200, html.into_bytes()));
        responses.insert(og_url.to_string(), (200, png_bytes.clone()));
        responses.insert(fav_url.to_string(), (200, webp_bytes.clone()));
        // Also register unsafe URLs in the mock so we can prove they are NEVER requested.
        responses.insert(
            "http://localhost/admin".to_string(),
            (200, b"<title>Secret</title>".to_vec()),
        );
        responses.insert(
            "https://100.64.0.1/tailscale".to_string(),
            (200, b"<title>Tailscale</title>".to_vec()),
        );

        let calls = Arc::new(AtomicUsize::new(0));
        let transport = MockHttpTransport {
            responses,
            call_count: Arc::clone(&calls),
        };
        let fetcher = LinkPreviewFetcher::new(Box::new(transport), thumbs_dir.clone());

        // 1. Unsafe URLs must be rejected BEFORE any network call (0 calls).
        fetcher.enqueue(LinkFetchJob {
            clip_id: "bad-1".to_string(),
            content_hash: "badhash1".to_string(),
            url: "http://localhost/admin".to_string(),
        });
        fetcher.enqueue(LinkFetchJob {
            clip_id: "bad-2".to_string(),
            content_hash: "badhash2".to_string(),
            url: "https://100.64.0.1/tailscale".to_string(),
        });
        thread::sleep(Duration::from_millis(40));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "unsafe URLs must trigger 0 network calls"
        );
        assert!(fetcher.poll_result().is_none());

        // 2. Safe public HTTPS URL fetches HTML + og:image + favicon (3 calls).
        fetcher.enqueue(LinkFetchJob {
            clip_id: "good-1".to_string(),
            content_hash: "deadbeef01".to_string(),
            url: page_url.to_string(),
        });

        let result = wait_for_result(&fetcher, Duration::from_secs(2))
            .expect("expected LinkFetchResult for public HTTPS URL");
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(result.clip_id, "good-1");
        assert_eq!(result.title.as_deref(), Some("GlazeClip Kinetic Prism"));
        assert_eq!(
            result.description.as_deref(),
            Some("Fluid clipboard craft & tactile speed.")
        );

        let og_path = PathBuf::from(result.og_thumb_path.expect("expected og_thumb_path"));
        assert!(og_path.ends_with("deadbeef01_og.png"));
        assert_eq!(std::fs::read(&og_path).unwrap(), png_bytes);

        let fav_path = PathBuf::from(result.favicon_path.expect("expected favicon_path"));
        assert!(fav_path.ends_with("deadbeef01_fav.webp"));
        assert_eq!(std::fs::read(&fav_path).unwrap(), webp_bytes);

        let _ = std::fs::remove_dir_all(&thumbs_dir);
    }

    #[test]
    fn non_image_og_response_and_private_og_url_fail_softly() {
        let thumbs_dir = std::env::temp_dir().join(format!(
            "glazeclip_link_fetcher_soft_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&thumbs_dir);

        let page_url = "https://example.com/article";
        let og_url = "https://example.com/not-an-image";
        let html = format!(
            r#"<html><head>
                <title>Soft Fail Article</title>
                <meta property="og:image" content="{og_url}" />
                <link rel="icon" href="https://127.0.0.1/evil.png" />
            </head></html>"#
        );

        let mut responses = HashMap::new();
        responses.insert(page_url.to_string(), (200, html.into_bytes()));
        responses.insert(
            og_url.to_string(),
            (200, b"<html>403 forbidden</html>".to_vec()),
        );

        let calls = Arc::new(AtomicUsize::new(0));
        let transport = MockHttpTransport {
            responses,
            call_count: Arc::clone(&calls),
        };
        let fetcher = LinkPreviewFetcher::new(Box::new(transport), thumbs_dir.clone());
        fetcher.enqueue(LinkFetchJob {
            clip_id: "soft-1".to_string(),
            content_hash: "soft01".to_string(),
            url: page_url.to_string(),
        });

        let result = wait_for_result(&fetcher, Duration::from_secs(2))
            .expect("expected LinkFetchResult even when og:image is non-image");
        // Only HTML + og:image called; 127.0.0.1 favicon was blocked before network call.
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(result.title.as_deref(), Some("Soft Fail Article"));
        assert_eq!(result.og_thumb_path, None);
        assert_eq!(result.favicon_path, None);

        let _ = std::fs::remove_dir_all(&thumbs_dir);
    }

    #[test]
    fn prefix_truncated_large_html_page_succeeds_where_strict_get_bytes_fails() {
        let thumbs_dir = std::env::temp_dir().join(format!(
            "glazeclip_link_fetcher_prefix_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&thumbs_dir);

        let page_url = "https://github.com/rust-lang/rust";
        let og_url = "https://opengraph.githubassets.com/1/rust-lang/rust";
        let fav_url = "https://github.com/favicon.ico";

        // Build a ~300 KiB head + ~300 KiB body (total > 600 KiB > HTML_MAX_BYTES = 512 KiB),
        // placing <meta property="og:title"> after 200 KiB of inline head scripts/padding.
        // Also verify that a 300 KiB HTML page (exceeding old 64 KiB cap) and a 600 KiB page
        // (exceeding 512 KiB strict get_bytes) both work cleanly via get_bytes_prefix!
        let head_padding = " ".repeat(200 * 1024);
        let body_padding = "x".repeat(400 * 1024);
        let html = format!(
            r#"<!doctype html><html><head>{head_padding}
            <meta property="og:title" content="rust-lang/rust: Empowering everyone" />
            <meta property="og:description" content="Systems programming language." />
            <meta property="og:image" content="{og_url}" />
            </head><body>{body_padding}</body></html>"#
        );
        assert!(html.len() > HTML_MAX_BYTES);

        let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRgithub_og".to_vec();
        let ico_bytes = vec![0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x10, 0x10];

        let mut responses = HashMap::new();
        responses.insert(page_url.to_string(), (200, html.into_bytes()));
        responses.insert(og_url.to_string(), (200, png_bytes.clone()));
        responses.insert(fav_url.to_string(), (200, ico_bytes.clone()));

        let calls = Arc::new(AtomicUsize::new(0));
        let transport = MockHttpTransport {
            responses,
            call_count: Arc::clone(&calls),
        };

        // Strict get_bytes rejects the >512 KiB HTML page (and a 300 KiB page at 64 KiB cap),
        // while get_bytes_prefix truncates cleanly at HTML_MAX_BYTES.
        assert!(transport
            .get_bytes(page_url, HTML_TIMEOUT, HTML_MAX_BYTES)
            .is_err());
        assert!(transport
            .get_bytes(page_url, HTML_TIMEOUT, 300 * 1024)
            .is_err());
        let (st, prefix_300k) = transport
            .get_bytes_prefix(page_url, HTML_TIMEOUT, 300 * 1024)
            .expect("get_bytes_prefix must truncate 300 KiB cleanly");
        assert_eq!(st, 200);
        assert_eq!(prefix_300k.len(), 300 * 1024);

        let fetcher = LinkPreviewFetcher::new(Box::new(transport), thumbs_dir.clone());
        fetcher.enqueue(LinkFetchJob {
            clip_id: "large-1".to_string(),
            content_hash: "largehash01".to_string(),
            url: page_url.to_string(),
        });

        let result = wait_for_result(&fetcher, Duration::from_secs(2))
            .expect("expected LinkFetchResult from prefix-truncated HTML");
        assert_eq!(
            result.title.as_deref(),
            Some("rust-lang/rust: Empowering everyone")
        );
        assert_eq!(
            result.description.as_deref(),
            Some("Systems programming language.")
        );
        assert_eq!(
            std::fs::read(result.og_thumb_path.expect("expected og_thumb_path")).unwrap(),
            png_bytes
        );
        assert_eq!(
            std::fs::read(result.favicon_path.expect("expected /favicon.ico fallback")).unwrap(),
            ico_bytes
        );

        let _ = std::fs::remove_dir_all(&thumbs_dir);
    }

    #[test]
    fn github_and_youtube_fallbacks_work_even_when_html_fetch_fails() {
        let thumbs_dir = std::env::temp_dir().join(format!(
            "glazeclip_link_fetcher_fallback_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&thumbs_dir);

        let gh_url = "https://github.com/rust-lang/cargo";
        let gh_og = "https://opengraph.githubassets.com/1/rust-lang/cargo";
        let gh_fav = "https://github.com/favicon.ico";

        let yt_url = "https://youtu.be/dQw4w9WgXcQ";
        let yt_og = "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg";

        let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRfallback_gh".to_vec();
        let jpg_bytes = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'];
        let ico_bytes = vec![0x00, 0x00, 0x01, 0x00, 0x01, 0x00];

        let mut responses = HashMap::new();
        // GitHub HTML returns HTTP 503; YouTube HTML is absent (simulating timeout/network error).
        responses.insert(gh_url.to_string(), (503, b"service unavailable".to_vec()));
        responses.insert(gh_og.to_string(), (200, png_bytes.clone()));
        responses.insert(gh_fav.to_string(), (200, ico_bytes.clone()));
        responses.insert(yt_og.to_string(), (200, jpg_bytes.clone()));

        let calls = Arc::new(AtomicUsize::new(0));
        let transport = MockHttpTransport {
            responses,
            call_count: Arc::clone(&calls),
        };
        let fetcher = LinkPreviewFetcher::new(Box::new(transport), thumbs_dir.clone());

        fetcher.enqueue(LinkFetchJob {
            clip_id: "gh-fail-html".to_string(),
            content_hash: "ghhash01".to_string(),
            url: gh_url.to_string(),
        });
        let gh_res = wait_for_result(&fetcher, Duration::from_secs(2))
            .expect("expected GitHub deterministic fallback on 503 HTML");
        assert_eq!(gh_res.clip_id, "gh-fail-html");
        assert_eq!(
            std::fs::read(gh_res.og_thumb_path.expect("expected gh og")).unwrap(),
            png_bytes
        );
        assert_eq!(
            std::fs::read(gh_res.favicon_path.expect("expected gh favicon")).unwrap(),
            ico_bytes
        );

        fetcher.enqueue(LinkFetchJob {
            clip_id: "yt-timeout-html".to_string(),
            content_hash: "ythash01".to_string(),
            url: yt_url.to_string(),
        });
        let yt_res = wait_for_result(&fetcher, Duration::from_secs(2))
            .expect("expected YouTube deterministic fallback on HTML error");
        assert_eq!(yt_res.clip_id, "yt-timeout-html");
        assert_eq!(
            std::fs::read(yt_res.og_thumb_path.expect("expected yt og")).unwrap(),
            jpg_bytes
        );

        let _ = std::fs::remove_dir_all(&thumbs_dir);
    }
}
