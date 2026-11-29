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

    /// Fetches up to `max_bytes` prefix bytes of an HTTP response without failing when the
    /// upstream body is larger than `max_bytes` (used for HTML `<head>` OpenGraph previews).
    fn get_bytes_prefix(
        &self,
        url: &str,
        timeout: Duration,
        max_bytes: usize,
    ) -> Result<(u16, Vec<u8>), String> {
        self.get_bytes(url, timeout, max_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StrictOnlyTransport;

    impl HttpTransport for StrictOnlyTransport {
        fn get_bytes(
            &self,
            _url: &str,
            _timeout: Duration,
            max_bytes: usize,
        ) -> Result<(u16, Vec<u8>), String> {
            let body = vec![b'a'; 128];
            if body.len() > max_bytes {
                return Err("too large".to_string());
            }
            Ok((200, body))
        }
    }

    struct PrefixTransport;

    impl HttpTransport for PrefixTransport {
        fn get_bytes(
            &self,
            _url: &str,
            _timeout: Duration,
            max_bytes: usize,
        ) -> Result<(u16, Vec<u8>), String> {
            let body = vec![b'x'; 256];
            if body.len() > max_bytes {
                return Err("too large".to_string());
            }
            Ok((200, body))
        }

        fn get_bytes_prefix(
            &self,
            _url: &str,
            _timeout: Duration,
            max_bytes: usize,
        ) -> Result<(u16, Vec<u8>), String> {
            let mut body = vec![b'x'; 256];
            body.truncate(max_bytes);
            Ok((200, body))
        }
    }

    #[test]
    fn default_get_bytes_prefix_delegates_to_get_bytes() {
        let t = StrictOnlyTransport;
        let (status, body) = t
            .get_bytes_prefix("https://example.com", Duration::from_secs(1), 256)
            .unwrap();
        assert_eq!(status, 200);
        assert_eq!(body.len(), 128);
        assert!(t
            .get_bytes_prefix("https://example.com", Duration::from_secs(1), 64)
            .is_err());
    }

    #[test]
    fn overridden_get_bytes_prefix_truncates_cleanly() {
        let t = PrefixTransport;
        assert!(t
            .get_bytes("https://example.com", Duration::from_secs(1), 64)
            .is_err());
        let (status, body) = t
            .get_bytes_prefix("https://example.com", Duration::from_secs(1), 64)
            .unwrap();
        assert_eq!(status, 200);
        assert_eq!(body.len(), 64);
    }
}
