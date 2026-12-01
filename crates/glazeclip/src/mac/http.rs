//! Native macOS `NSURLSession` implementation of `glaze_updater::HttpTransport` (0 KB TLS bloat).

use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use glaze_updater::HttpTransport;
use objc2::rc::Retained;
use objc2_foundation::{
    NSData, NSError, NSHTTPURLResponse, NSMutableURLRequest, NSString, NSURLRequestCachePolicy,
    NSURLResponse, NSURLSession, NSURL,
};

/// Browser-compatible `User-Agent` so GitHub, YouTube, Notion, X, and Cloudflare sites
/// serve OpenGraph `<head>` metadata reliably.
pub const MAC_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15 GlazeClip/0.4.12";

/// Browser-compatible `Accept` header covering HTML pages, OpenGraph images, and favicons.
pub const MAC_ACCEPT_HEADER: &str =
    "text/html,application/xhtml+xml,application/xml;q=0.9,image/*,*/*;q=0.8";

/// macOS `NSURLSession`-backed HTTPS transport for the signed auto-updater and link previews.
#[derive(Debug, Default, Clone)]
pub struct MacHttpTransport;

impl MacHttpTransport {
    pub fn new() -> Self {
        Self
    }

    fn fetch_bytes(
        &self,
        url: &str,
        timeout: Duration,
        max_bytes: usize,
        truncate_prefix: bool,
    ) -> Result<(u16, Vec<u8>), String> {
        let ns_url_str = NSString::from_str(url);
        let ns_url =
            NSURL::URLWithString(&ns_url_str).ok_or_else(|| format!("invalid URL: {url}"))?;

        let req: Retained<NSMutableURLRequest> =
            NSMutableURLRequest::requestWithURL_cachePolicy_timeoutInterval(
                &ns_url,
                NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
                timeout.as_secs_f64(),
            );
        req.setHTTPMethod(&NSString::from_str("GET"));
        req.setValue_forHTTPHeaderField(
            Some(&NSString::from_str(MAC_USER_AGENT)),
            &NSString::from_str("User-Agent"),
        );
        req.setValue_forHTTPHeaderField(
            Some(&NSString::from_str(MAC_ACCEPT_HEADER)),
            &NSString::from_str("Accept"),
        );

        let session = NSURLSession::sharedSession();
        let (tx, rx) = mpsc::channel::<Result<(u16, Vec<u8>), String>>();

        let block = RcBlock::new(
            move |data: *mut NSData, response: *mut NSURLResponse, error: *mut NSError| {
                let res = unsafe {
                    if let Some(err) = error.as_ref() {
                        Err(err.localizedDescription().to_string())
                    } else {
                        let status = response
                            .as_ref()
                            .and_then(|r| r.downcast_ref::<NSHTTPURLResponse>())
                            .map(|h| h.statusCode() as u16)
                            .unwrap_or(0);
                        let mut bytes = data.as_ref().map(|d| d.to_vec()).unwrap_or_default();
                        if bytes.len() > max_bytes {
                            if truncate_prefix {
                                bytes.truncate(max_bytes);
                                Ok((status, bytes))
                            } else {
                                Err(format!(
                                    "response body ({} bytes) exceeds limit ({max_bytes} bytes)",
                                    bytes.len()
                                ))
                            }
                        } else {
                            Ok((status, bytes))
                        }
                    }
                };
                let _ = tx.send(res);
            },
        );

        let task = unsafe { session.dataTaskWithRequest_completionHandler(&req, &block) };
        task.resume();

        match rx.recv_timeout(timeout + Duration::from_secs(2)) {
            Ok(result) => result,
            Err(_) => {
                task.cancel();
                Err(format!("NSURLSession request timed out after {timeout:?}"))
            }
        }
    }
}

impl HttpTransport for MacHttpTransport {
    fn get_bytes(
        &self,
        url: &str,
        timeout: Duration,
        max_bytes: usize,
    ) -> Result<(u16, Vec<u8>), String> {
        self.fetch_bytes(url, timeout, max_bytes, false)
    }

    fn get_bytes_prefix(
        &self,
        url: &str,
        timeout: Duration,
        max_bytes: usize,
    ) -> Result<(u16, Vec<u8>), String> {
        self.fetch_bytes(url, timeout, max_bytes, true)
    }
}
