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

use glaze_core::link_preview::{is_safe_public_preview_url, parse_html_metadata};
use glaze_updater::HttpTransport;

/// Maximum HTML bytes fetched for `<head>` metadata extraction (64 KiB).
pub const HTML_MAX_BYTES: usize = 65_536;
/// HTTP timeout for fetching page HTML.
pub const HTML_TIMEOUT: Duration = Duration::from_secs(4);

/// Maximum bytes fetched for an Open Graph preview image (2 MiB).
pub const OG_IMAGE_MAX_BYTES: usize = 2 * 1024 * 1024;
/// HTTP timeout for fetching an Open Graph preview image.
pub const OG_IMAGE_TIMEOUT: Duration = Duration::from_secs(5);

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

    let (status, body) = transport
        .get_bytes(&job.url, HTML_TIMEOUT, HTML_MAX_BYTES)
        .ok()?;
    if !(200..300).contains(&status) {
        return None;
    }

    let html = String::from_utf8_lossy(&body);
    let meta = parse_html_metadata(&html, &job.url);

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
}
