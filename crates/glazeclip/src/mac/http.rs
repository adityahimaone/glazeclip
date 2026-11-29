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

/// macOS `NSURLSession`-backed HTTPS transport for the signed auto-updater.
#[derive(Debug, Default, Clone)]
pub struct MacHttpTransport;

impl MacHttpTransport {
    pub fn new() -> Self {
        Self
    }
}

impl HttpTransport for MacHttpTransport {
    fn get_bytes(
        &self,
        url: &str,
        timeout: Duration,
        max_bytes: usize,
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
            Some(&NSString::from_str("GlazeClip/0.1.0 (macOS)")),
            &NSString::from_str("User-Agent"),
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
                        let bytes = data.as_ref().map(|d| d.to_vec()).unwrap_or_default();
                        if bytes.len() > max_bytes {
                            Err(format!(
                                "response body ({} bytes) exceeds limit ({max_bytes} bytes)",
                                bytes.len()
                            ))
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
