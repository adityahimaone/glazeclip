//! Zero-bloat Windows HTTP transport using WinRT `Windows.Web.Http.HttpClient`.

use std::time::{Duration, Instant};

use glaze_updater::HttpTransport;
use windows::core::HSTRING;
use windows::Foundation::Uri;
use windows::Storage::Streams::DataReader;
use windows::Web::Http::HttpClient;

/// Native Windows HTTP transport backed by WinRT `Windows.Web.Http.HttpClient`
/// (uses OS TLS stack with 0 KB bundled TLS bloat).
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
        let deadline = Instant::now() + timeout;
        let uri =
            Uri::CreateUri(&HSTRING::from(url)).map_err(|e| format!("invalid URI '{url}': {e}"))?;
        let client = HttpClient::new().map_err(|e| format!("WinRT HttpClient::new failed: {e}"))?;

        let response_op = client
            .GetAsync(&uri)
            .map_err(|e| format!("HttpClient::GetAsync failed: {e}"))?;
        let response = response_op
            .get()
            .map_err(|e| format!("HttpClient::GetAsync wait failed: {e}"))?;

        if Instant::now() > deadline {
            return Err("HTTP request timed out".to_string());
        }

        let status = response
            .StatusCode()
            .map_err(|e| format!("HttpResponseMessage::StatusCode failed: {e}"))?
            .0 as u16;

        let content = response
            .Content()
            .map_err(|e| format!("HttpResponseMessage::Content failed: {e}"))?;
        let buffer = content
            .ReadAsBufferAsync()
            .map_err(|e| format!("IHttpContent::ReadAsBufferAsync failed: {e}"))?
            .get()
            .map_err(|e| format!("ReadAsBufferAsync wait failed: {e}"))?;

        if Instant::now() > deadline {
            return Err("HTTP body read timed out".to_string());
        }

        let len = buffer
            .Length()
            .map_err(|e| format!("IBuffer::Length failed: {e}"))? as usize;
        if !truncate_to_prefix && len > max_bytes {
            return Err(format!(
                "response size {len} exceeds max_bytes limit ({max_bytes})"
            ));
        }

        let read_len = if truncate_to_prefix {
            len.min(max_bytes)
        } else {
            len
        };
        let mut bytes = vec![0u8; read_len];
        if read_len > 0 {
            let reader = DataReader::FromBuffer(&buffer)
                .map_err(|e| format!("DataReader::FromBuffer failed: {e}"))?;
            reader
                .ReadBytes(&mut bytes)
                .map_err(|e| format!("DataReader::ReadBytes failed: {e}"))?;
        }

        Ok((status, bytes))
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
