//! Pure-Rust HTTP transport trait implemented by native OS clients (`NSURLSession` / WinRT `HttpClient`).

use std::time::Duration;

/// Abstract HTTP GET transport for fetching manifests and release artifacts.
pub trait HttpTransport: Send + Sync {
    /// Performs an HTTP GET request and returns `(status_code, body_bytes)`.
    ///
    /// Implementations must enforce `timeout` and reject responses larger than `max_bytes`.
    fn get_bytes(
        &self,
        url: &str,
        timeout: Duration,
        max_bytes: usize,
    ) -> Result<(u16, Vec<u8>), String>;
}
