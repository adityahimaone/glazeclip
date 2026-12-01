//! Zero-bloat native Windows HTTPS transport using Win32 `WinHTTP`.
//!
//! Uses the OS native TLS stack with zero COM/WinRT apartment requirements (safe on any worker
//! thread), browser-compatible `User-Agent` & `Accept` headers so GitHub/YouTube/Cloudflare serve
//! OpenGraph metadata reliably, real per-phase timeouts, and true streaming prefix caps so large
//! HTML pages stop downloading the moment `max_bytes` is reached.

use std::ffi::c_void;
use std::time::{Duration, Instant};

use glaze_updater::HttpTransport;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD,
    WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

/// Browser-compatible `User-Agent` matching macOS `MAC_USER_AGENT` reliability for OpenGraph fetches.
pub const WIN_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 GlazeClip/0.4.12";

/// Browser-compatible `Accept` & `Accept-Language` headers for HTML `<head>`, OG images, and favicons.
const WIN_REQUEST_HEADERS: &str = "Accept: text/html,application/xhtml+xml,application/xml;q=0.9,image/*,*/*;q=0.8\r\nAccept-Language: en-US,en;q=0.9\r\n";

struct WinHttpHandle(*mut c_void);

impl WinHttpHandle {
    fn new(raw: *mut c_void, label: &str) -> Result<Self, String> {
        if raw.is_null() {
            Err(format!("{label} returned null handle"))
        } else {
            Ok(Self(raw))
        }
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

struct ParsedUrl {
    is_https: bool,
    host: String,
    port: u16,
    path_and_query: String,
}

fn parse_http_url(url: &str) -> Result<ParsedUrl, String> {
    let trimmed = url.trim();
    let (is_https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("unsupported URL scheme: {url}"));
    };

    // Strip any fragment (`#...`)
    let no_frag = rest.split('#').next().unwrap_or(rest);
    let (authority, path_and_query) = match no_frag.find(['/', '?']) {
        Some(idx) if no_frag.as_bytes()[idx] == b'/' => {
            (&no_frag[..idx], no_frag[idx..].to_string())
        }
        Some(idx) => (&no_frag[..idx], format!("/{}", &no_frag[idx..])),
        None => (no_frag, "/".to_string()),
    };

    if authority.is_empty() || authority.contains('@') {
        return Err(format!("invalid URL authority: {url}"));
    }

    let default_port = if is_https { 443 } else { 80 };
    let (host, port) = if authority.starts_with('[') {
        // IPv6 literal `[::1]:port`
        let Some(end) = authority.find(']') else {
            return Err(format!("malformed IPv6 host: {url}"));
        };
        let h = authority[1..end].to_string();
        let after = &authority[end + 1..];
        let p = if let Some(ps) = after.strip_prefix(':') {
            let Ok(parsed_port) = ps.parse::<u16>() else {
                return Err(format!("invalid URL port: {url}"));
            };
            parsed_port
        } else {
            default_port
        };
        (h, p)
    } else if let Some((h, ps)) = authority.rsplit_once(':') {
        let Ok(p) = ps.parse::<u16>() else {
            return Err(format!("invalid URL port: {url}"));
        };
        (h.to_string(), p)
    } else {
        (authority.to_string(), default_port)
    };

    if host.is_empty() {
        return Err(format!("empty URL host: {url}"));
    }

    Ok(ParsedUrl {
        is_https,
        host,
        port,
        path_and_query,
    })
}

/// Native Windows HTTPS transport backed by Win32 `WinHTTP`.
#[derive(Debug, Default)]
pub struct WinHttpTransport;

impl WinHttpTransport {
    pub fn new() -> Self {
        Self
    }

    fn fetch_bytes(
        url: &str,
        timeout: Duration,
        max_bytes: usize,
        truncate_to_prefix: bool,
    ) -> Result<(u16, Vec<u8>), String> {
        let parsed = parse_http_url(url)?;
        let deadline = Instant::now() + timeout;
        let timeout_ms = timeout.as_millis().clamp(1_000, 30_000) as i32;

        let ua_wide = HSTRING::from(WIN_USER_AGENT);
        let host_wide = HSTRING::from(parsed.host.as_str());
        let path_wide = HSTRING::from(parsed.path_and_query.as_str());
        let headers_utf16: Vec<u16> = WIN_REQUEST_HEADERS.encode_utf16().collect();

        unsafe {
            let session = WinHttpHandle::new(
                WinHttpOpen(
                    &ua_wide,
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    0,
                ),
                "WinHttpOpen",
            )?;
            let _ = WinHttpSetTimeouts(
                session.as_ptr(),
                timeout_ms,
                timeout_ms,
                timeout_ms,
                timeout_ms,
            );

            let connect = WinHttpHandle::new(
                WinHttpConnect(session.as_ptr(), &host_wide, parsed.port, 0),
                "WinHttpConnect",
            )?;

            let req_flags = if parsed.is_https {
                WINHTTP_FLAG_SECURE
            } else {
                WINHTTP_OPEN_REQUEST_FLAGS::default()
            };
            let request = WinHttpHandle::new(
                WinHttpOpenRequest(
                    connect.as_ptr(),
                    w!("GET"),
                    &path_wide,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    std::ptr::null(),
                    req_flags,
                ),
                "WinHttpOpenRequest",
            )?;

            let _ = WinHttpAddRequestHeaders(
                request.as_ptr(),
                &headers_utf16,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            );

            WinHttpSendRequest(request.as_ptr(), None, None, 0, 0, 0)
                .map_err(|e| format!("WinHttpSendRequest failed: {e}"))?;
            WinHttpReceiveResponse(request.as_ptr(), std::ptr::null_mut())
                .map_err(|e| format!("WinHttpReceiveResponse failed: {e}"))?;

            let mut status_code: u32 = 0;
            let mut status_len = std::mem::size_of::<u32>() as u32;
            WinHttpQueryHeaders(
                request.as_ptr(),
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut status_code as *mut u32).cast()),
                &mut status_len,
                std::ptr::null_mut(),
            )
            .map_err(|e| format!("WinHttpQueryHeaders(status) failed: {e}"))?;

            let mut out = Vec::with_capacity(max_bytes.min(65_536));
            let mut chunk = [0u8; 16_384];
            loop {
                if Instant::now() > deadline {
                    if truncate_to_prefix && !out.is_empty() {
                        break;
                    }
                    return Err("WinHTTP body read timed out".to_string());
                }

                let to_read = if truncate_to_prefix {
                    let rem = max_bytes.saturating_sub(out.len());
                    if rem == 0 {
                        break;
                    }
                    chunk.len().min(rem) as u32
                } else {
                    chunk.len() as u32
                };

                let mut bytes_read: u32 = 0;
                WinHttpReadData(
                    request.as_ptr(),
                    chunk.as_mut_ptr().cast(),
                    to_read,
                    &mut bytes_read,
                )
                .map_err(|e| format!("WinHttpReadData failed: {e}"))?;

                if bytes_read == 0 {
                    break;
                }
                out.extend_from_slice(&chunk[..bytes_read as usize]);

                if !truncate_to_prefix && out.len() > max_bytes {
                    return Err(format!("response exceeds max_bytes limit ({max_bytes})"));
                }
            }

            Ok((status_code as u16, out))
        }
    }
}

impl HttpTransport for WinHttpTransport {
    fn get_bytes(
        &self,
        url: &str,
        timeout: Duration,
        max_bytes: usize,
    ) -> Result<(u16, Vec<u8>), String> {
        Self::fetch_bytes(url, timeout, max_bytes, false)
    }

    fn get_bytes_prefix(
        &self,
        url: &str,
        timeout: Duration,
        max_bytes: usize,
    ) -> Result<(u16, Vec<u8>), String> {
        Self::fetch_bytes(url, timeout, max_bytes, true)
    }
}
