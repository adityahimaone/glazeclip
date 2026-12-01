//! Native Windows clipboard backend using Win32 DataExchange, Shell, and SendInput APIs.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use glaze_core::model::{PrivacyMarkers, RawClipboardPayload};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, GetDIBits, GetObjectW, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Ole::{CF_BITMAP, CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_CONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RMENU, VK_RSHIFT, VK_RWIN,
    VK_SHIFT,
};
use windows::Win32::UI::Shell::{DragQueryFileW, DROPFILES, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use crate::backend::ClipboardBackend;

/// Native Windows [`ClipboardBackend`] backed by the Win32 clipboard API.
#[derive(Debug, Default)]
pub struct WinClipboardBackend;

impl WinClipboardBackend {
    pub fn new() -> Self {
        Self
    }
}

struct OpenClipboardGuard;

impl OpenClipboardGuard {
    fn open() -> Result<Self, String> {
        // Retry briefly when another app (or Windows Clipboard History) momentarily holds the lock.
        let mut last_err = String::new();
        for attempt in 0..6 {
            // SAFETY: Opening the clipboard with a null HWND associates it with the current task.
            match unsafe { OpenClipboard(HWND::default()) } {
                Ok(()) => return Ok(Self),
                Err(e) => {
                    last_err = e.to_string();
                    if attempt < 5 {
                        thread::sleep(Duration::from_millis(10));
                    }
                }
            }
        }
        Err(format!("OpenClipboard failed: {last_err}"))
    }
}

impl Drop for OpenClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: Always paired with a successful `OpenClipboard`.
        let _ = unsafe { CloseClipboard() };
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsString::from(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn register_format(name: &str) -> Option<u32> {
    let wide = to_wide_null(name);
    // SAFETY: `wide` is NUL-terminated UTF-16.
    let fmt = unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) };
    if fmt == 0 {
        None
    } else {
        Some(fmt)
    }
}

fn format_available(format: u32) -> bool {
    // SAFETY: Pure query against the clipboard format list.
    unsafe { IsClipboardFormatAvailable(format).is_ok() }
}

fn read_global_bytes(format: u32) -> Option<Vec<u8>> {
    // SAFETY: Caller holds `OpenClipboardGuard`.
    let handle = unsafe { GetClipboardData(format) }.ok()?;
    let hglobal = HGLOBAL(handle.0);
    let size = unsafe { GlobalSize(hglobal) };
    if size == 0 {
        return None;
    }
    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, size) }.to_vec();
    let _ = unsafe { GlobalUnlock(hglobal) };
    Some(bytes)
}

fn read_unicode_text() -> Option<String> {
    let bytes = read_global_bytes(u32::from(CF_UNICODETEXT.0))?;
    let u16s: Vec<u16> = bytes
        .chunks(2)
        .filter(|chunk| chunk.len() == 2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .take_while(|&c| c != 0)
        .collect();
    if u16s.is_empty() {
        return None;
    }
    Some(OsString::from_wide(&u16s).to_string_lossy().into_owned())
}

fn read_drop_files() -> Vec<String> {
    let mut paths = Vec::new();
    // SAFETY: Caller holds `OpenClipboardGuard`.
    let Ok(handle) = (unsafe { GetClipboardData(u32::from(CF_HDROP.0)) }) else {
        return paths;
    };
    let hdrop = HDROP(handle.0);
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
    for index in 0..count {
        let len = unsafe { DragQueryFileW(hdrop, index, None) };
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let written = unsafe { DragQueryFileW(hdrop, index, Some(&mut buf)) };
        if written > 0 {
            buf.truncate(written as usize);
            paths.push(OsString::from_wide(&buf).to_string_lossy().into_owned());
        }
    }
    paths
}

fn read_dword_format(name: &str) -> Option<u32> {
    let fmt = register_format(name)?;
    if !format_available(fmt) {
        return None;
    }
    let bytes = read_global_bytes(fmt)?;
    if bytes.len() < 4 {
        return None;
    }
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_privacy_markers() -> PrivacyMarkers {
    let exclude_monitor = register_format("ExcludeClipboardContentFromMonitorProcessing")
        .is_some_and(format_available);
    let cannot_include_history =
        read_dword_format("CanIncludeInClipboardHistory").is_some_and(|v| v == 0);
    let cannot_upload_cloud =
        read_dword_format("CanUploadToCloudClipboard").is_some_and(|v| v == 0);

    PrivacyMarkers {
        concealed: exclude_monitor || cannot_include_history,
        transient: exclude_monitor,
        auto_generated: false,
        exclude_from_cloud: cannot_upload_cloud || cannot_include_history,
    }
}

fn foreground_process_name() -> Option<String> {
    // SAFETY: Win32 foreground window & limited process query APIs.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid: u32 = 0;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        let query_ok = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = CloseHandle(process);
        if !query_ok || size == 0 {
            return None;
        }
        buf.truncate(size as usize);
        let full_path = OsString::from_wide(&buf).to_string_lossy().into_owned();
        Path::new(&full_path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .or(Some(full_path))
    }
}

fn set_clipboard_bytes(format: u32, data: &[u8]) -> Result<(), String> {
    // SAFETY: Allocates movable global memory, copies `data`, and transfers ownership to the OS
    // via `SetClipboardData`. Caller holds `OpenClipboardGuard`.
    unsafe {
        let hglobal = GlobalAlloc(GMEM_MOVEABLE, data.len())
            .map_err(|e| format!("GlobalAlloc failed: {e}"))?;
        let ptr = GlobalLock(hglobal);
        if ptr.is_null() {
            return Err("GlobalLock failed".to_string());
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
        let _ = GlobalUnlock(hglobal);
        SetClipboardData(format, HANDLE(hglobal.0))
            .map_err(|e| format!("SetClipboardData failed: {e}"))?;
    }
    Ok(())
}

fn set_clipboard_drop_files(file_paths: &[String]) -> Result<(), String> {
    let header_size = std::mem::size_of::<DROPFILES>();
    let mut wide_paths: Vec<u16> = Vec::new();
    for path in file_paths {
        wide_paths.extend(OsString::from(path).encode_wide());
        wide_paths.push(0);
    }
    wide_paths.push(0); // double NUL terminator

    let total_bytes = header_size + wide_paths.len() * 2;
    let mut buf = vec![0u8; total_bytes];
    let header = DROPFILES {
        pFiles: header_size as u32,
        fWide: true.into(),
        ..Default::default()
    };
    // SAFETY: `DROPFILES` is POD and fits within `buf[..header_size]`.
    unsafe {
        std::ptr::copy_nonoverlapping(
            (&header as *const DROPFILES) as *const u8,
            buf.as_mut_ptr(),
            header_size,
        );
    }
    let payload_bytes = &mut buf[header_size..];
    for (idx, unit) in wide_paths.iter().enumerate() {
        let le = unit.to_le_bytes();
        payload_bytes[idx * 2] = le[0];
        payload_bytes[idx * 2 + 1] = le[1];
    }

    set_clipboard_bytes(u32::from(CF_HDROP.0), &buf)
}

/// Reads a `CF_BITMAP` handle via GDI `GetDIBits` and encodes it to PNG bytes.
fn read_hbitmap_as_png() -> Option<Vec<u8>> {
    // SAFETY: Caller holds `OpenClipboardGuard`.
    let handle = unsafe { GetClipboardData(u32::from(CF_BITMAP.0)) }.ok()?;
    let hbm = HBITMAP(handle.0);
    if hbm.0.is_null() {
        return None;
    }

    let mut bm = BITMAP::default();
    let got = unsafe {
        GetObjectW(
            HGDIOBJ(hbm.0),
            std::mem::size_of::<BITMAP>() as i32,
            Some((&mut bm as *mut BITMAP).cast()),
        )
    };
    if got == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
        return None;
    }

    let w = bm.bmWidth as u32;
    let h = bm.bmHeight as u32;
    let byte_len = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    let mut bgra = vec![0u8; byte_len];

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bm.bmWidth,
            biHeight: -bm.bmHeight, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0, // BI_RGB
            biSizeImage: byte_len as u32,
            ..Default::default()
        },
        ..Default::default()
    };

    let hdc = unsafe { CreateCompatibleDC(None) };
    if hdc.0.is_null() {
        return None;
    }
    let lines = unsafe {
        GetDIBits(
            hdc,
            hbm,
            0,
            h,
            Some(bgra.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    let _ = unsafe { DeleteDC(hdc) };
    if lines == 0 {
        return None;
    }

    let mut any_nonzero_alpha = false;
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2); // BGRA -> RGBA
        if px[3] != 0 {
            any_nonzero_alpha = true;
        }
    }
    if !any_nonzero_alpha {
        for px in bgra.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }
    crate::dib::encode_rgba_to_png(w, h, &bgra)
}

/// Reads clipboard image bytes from `PNG`, `CF_DIBV5`, `CF_DIB`, or `CF_BITMAP`
/// (ensuring screenshots from Lightshot, Greenshot, Snipping Tool, Paint, and browsers all work).
fn read_clipboard_image_png() -> Option<Vec<u8>> {
    if let Some(png_bytes) = register_format("PNG").and_then(read_global_bytes) {
        if png_bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Some(png_bytes);
        }
    }
    if let Some(dib5) = read_global_bytes(u32::from(CF_DIBV5.0)) {
        if let Some(png_bytes) = crate::dib::dib_to_png(&dib5) {
            return Some(png_bytes);
        }
    }
    if let Some(dib) = read_global_bytes(u32::from(CF_DIB.0)) {
        if let Some(png_bytes) = crate::dib::dib_to_png(&dib) {
            return Some(png_bytes);
        }
    }
    read_hbitmap_as_png()
}

impl ClipboardBackend for WinClipboardBackend {
    fn change_token(&self) -> u64 {
        // SAFETY: Thread-safe Win32 query.
        u64::from(unsafe { GetClipboardSequenceNumber() })
    }

    fn read_current(&self) -> Option<RawClipboardPayload> {
        let _guard = OpenClipboardGuard::open().ok()?;
        let privacy = read_privacy_markers();
        let source_app = foreground_process_name();

        let plain_text = read_unicode_text();
        let file_paths = read_drop_files();

        let html = register_format("HTML Format")
            .and_then(read_global_bytes)
            .and_then(|b| String::from_utf8(b).ok())
            .map(|s| s.trim_end_matches('\0').to_string());

        let rtf = register_format("Rich Text Format").and_then(read_global_bytes);
        let image_bytes = read_clipboard_image_png();

        if plain_text.is_none()
            && html.is_none()
            && rtf.is_none()
            && image_bytes.is_none()
            && file_paths.is_empty()
            && !privacy.concealed
            && !privacy.transient
            && !privacy.exclude_from_cloud
        {
            return None;
        }

        Some(RawClipboardPayload {
            plain_text,
            rtf,
            html,
            image_bytes,
            file_paths,
            source_app,
            source_bundle_id: None,
            privacy,
            captured_at_ms: now_ms(),
        })
    }

    fn write_payload(
        &self,
        text: Option<&str>,
        html: Option<&[u8]>,
        rtf: Option<&[u8]>,
        image_png: Option<&[u8]>,
        file_paths: &[String],
        as_plain_text: bool,
        concealed: bool,
    ) -> Result<(), String> {
        let _guard = OpenClipboardGuard::open()?;
        // SAFETY: Caller holds `OpenClipboardGuard`.
        unsafe { EmptyClipboard() }.map_err(|e| format!("EmptyClipboard failed: {e}"))?;

        if let Some(t) = text {
            let wide = to_wide_null(t);
            let mut bytes = Vec::with_capacity(wide.len() * 2);
            for unit in wide {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            set_clipboard_bytes(u32::from(CF_UNICODETEXT.0), &bytes)?;
        }

        if !as_plain_text {
            if let Some(h) = html {
                if let Some(fmt) = register_format("HTML Format") {
                    set_clipboard_bytes(fmt, h)?;
                }
            }
            if let Some(r) = rtf {
                if let Some(fmt) = register_format("Rich Text Format") {
                    set_clipboard_bytes(fmt, r)?;
                }
            }
            if let Some(png) = image_png {
                if let Some(fmt) = register_format("PNG") {
                    set_clipboard_bytes(fmt, png)?;
                }
                if let Some(dib) = crate::dib::png_to_dib(png) {
                    let _ = set_clipboard_bytes(u32::from(CF_DIB.0), &dib);
                }
            }
            if !file_paths.is_empty() {
                set_clipboard_drop_files(file_paths)?;
            }
        }

        if concealed {
            if let Some(fmt) = register_format("ExcludeClipboardContentFromMonitorProcessing") {
                let _ = set_clipboard_bytes(fmt, &0u32.to_le_bytes());
            }
            if let Some(fmt) = register_format("CanIncludeInClipboardHistory") {
                let _ = set_clipboard_bytes(fmt, &0u32.to_le_bytes());
            }
        }

        Ok(())
    }

    fn clear_clipboard(&self) -> Result<(), String> {
        let _guard = OpenClipboardGuard::open()?;
        // SAFETY: Caller holds `OpenClipboardGuard`.
        unsafe { EmptyClipboard() }.map_err(|e| format!("EmptyClipboard failed: {e}"))?;
        Ok(())
    }

    fn can_direct_paste(&self) -> bool {
        true
    }

    fn send_paste_shortcut(&self) -> Result<(), String> {
        const VK_V: VIRTUAL_KEY = VIRTUAL_KEY(0x56);

        let key_event = |vk: VIRTUAL_KEY, key_up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: if key_up {
                        KEYEVENTF_KEYUP
                    } else {
                        Default::default()
                    },
                    ..Default::default()
                },
            },
        };

        let mut inputs = Vec::with_capacity(12);
        // Release any physically held Shift/Alt/Win modifiers (e.g., Shift+Enter or Ctrl+Shift+1..9)
        // so the target window receives a clean Ctrl+V instead of Ctrl+Shift+V / Ctrl+Alt+V.
        let conflicting_mods = [
            VK_SHIFT, VK_LSHIFT, VK_RSHIFT, VK_MENU, VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN,
        ];
        for vk in conflicting_mods {
            if (unsafe { GetAsyncKeyState(i32::from(vk.0)) } as u16 & 0x8000) != 0 {
                inputs.push(key_event(vk, true));
            }
        }
        inputs.push(key_event(VK_CONTROL, false));
        inputs.push(key_event(VK_V, false));
        inputs.push(key_event(VK_V, true));
        inputs.push(key_event(VK_CONTROL, true));

        // SAFETY: `inputs` is a valid contiguous slice of `INPUT` structs.
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent as usize != inputs.len() {
            return Err(format!(
                "SendInput sent {sent} of {} keyboard events",
                inputs.len()
            ));
        }
        Ok(())
    }
}
