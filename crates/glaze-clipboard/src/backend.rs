//! Cross-platform clipboard backend trait and in-memory mock for testing.

use std::sync::Mutex;

use glaze_core::model::{PrivacyMarkers, RawClipboardPayload};

/// OS clipboard backend abstraction.
pub trait ClipboardBackend: Send {
    /// Returns a monotonically changing token (e.g. `changeCount` on macOS,
    /// `GetClipboardSequenceNumber` on Windows) that changes whenever the clipboard updates.
    fn change_token(&self) -> u64;

    /// Reads the current OS clipboard contents, or `None` if empty or unreadable.
    fn read_current(&self) -> Option<RawClipboardPayload>;

    /// Writes a payload to the OS clipboard.
    ///
    /// When `as_plain_text` is `true`, rich formats (HTML, RTF, images, files) are omitted.
    /// When `concealed` is `true`, OS privacy markers are attached so password managers
    /// and clipboard history tools (including GlazeClip) treat it as sensitive.
    #[allow(clippy::too_many_arguments)]
    fn write_payload(
        &self,
        text: Option<&str>,
        html: Option<&[u8]>,
        rtf: Option<&[u8]>,
        image_png: Option<&[u8]>,
        file_paths: &[String],
        as_plain_text: bool,
        concealed: bool,
    ) -> Result<(), String>;

    /// Clears all contents from the OS clipboard.
    fn clear_clipboard(&self) -> Result<(), String>;

    /// Returns `true` if the OS allows synthesizing a direct paste shortcut (`Cmd+V` / `Ctrl+V`).
    fn can_direct_paste(&self) -> bool;

    /// Sends the OS paste shortcut (`Cmd+V` on macOS, `Ctrl+V` on Windows) to the active app.
    fn send_paste_shortcut(&self) -> Result<(), String>;
}

/// Recorded write call stored by [`MockClipboardBackend`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockWriteCall {
    pub text: Option<String>,
    pub html: Option<Vec<u8>>,
    pub rtf: Option<Vec<u8>>,
    pub image_png: Option<Vec<u8>>,
    pub file_paths: Vec<String>,
    pub as_plain_text: bool,
    pub concealed: bool,
}

#[derive(Debug, Default)]
struct MockState {
    token: u64,
    current: Option<RawClipboardPayload>,
    writes: Vec<MockWriteCall>,
    clear_count: usize,
    paste_count: usize,
    direct_paste_allowed: bool,
}

/// Thread-safe in-memory [`ClipboardBackend`] implementation for unit tests.
#[derive(Debug)]
pub struct MockClipboardBackend {
    state: Mutex<MockState>,
}

impl Default for MockClipboardBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MockClipboardBackend {
    /// Creates an empty mock backend with direct paste enabled.
    pub fn new() -> Self {
        Self {
            state: Mutex::new(MockState {
                direct_paste_allowed: true,
                ..MockState::default()
            }),
        }
    }

    /// Simulates an external application copying a payload to the clipboard.
    pub fn set_external_payload(&self, payload: RawClipboardPayload) {
        let mut state = self.state.lock().expect("mock clipboard mutex poisoned");
        state.token += 1;
        state.current = Some(payload);
    }

    /// Configures whether [`ClipboardBackend::can_direct_paste`] returns `true`.
    pub fn set_direct_paste_allowed(&self, allowed: bool) {
        let mut state = self.state.lock().expect("mock clipboard mutex poisoned");
        state.direct_paste_allowed = allowed;
    }

    /// Returns a snapshot of all recorded [`ClipboardBackend::write_payload`] calls.
    pub fn writes(&self) -> Vec<MockWriteCall> {
        self.state
            .lock()
            .expect("mock clipboard mutex poisoned")
            .writes
            .clone()
    }

    /// Returns the number of times [`ClipboardBackend::clear_clipboard`] was called.
    pub fn clear_count(&self) -> usize {
        self.state
            .lock()
            .expect("mock clipboard mutex poisoned")
            .clear_count
    }

    /// Returns the number of times [`ClipboardBackend::send_paste_shortcut`] succeeded.
    pub fn paste_count(&self) -> usize {
        self.state
            .lock()
            .expect("mock clipboard mutex poisoned")
            .paste_count
    }
}

impl ClipboardBackend for MockClipboardBackend {
    fn change_token(&self) -> u64 {
        self.state
            .lock()
            .expect("mock clipboard mutex poisoned")
            .token
    }

    fn read_current(&self) -> Option<RawClipboardPayload> {
        self.state
            .lock()
            .expect("mock clipboard mutex poisoned")
            .current
            .clone()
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
        let mut state = self.state.lock().expect("mock clipboard mutex poisoned");
        state.token += 1;

        let call = MockWriteCall {
            text: text.map(ToOwned::to_owned),
            html: if as_plain_text {
                None
            } else {
                html.map(|b| b.to_vec())
            },
            rtf: if as_plain_text {
                None
            } else {
                rtf.map(|b| b.to_vec())
            },
            image_png: if as_plain_text {
                None
            } else {
                image_png.map(|b| b.to_vec())
            },
            file_paths: if as_plain_text {
                Vec::new()
            } else {
                file_paths.to_vec()
            },
            as_plain_text,
            concealed,
        };

        state.current = Some(RawClipboardPayload {
            plain_text: call.text.clone(),
            rtf: call.rtf.clone(),
            html: call
                .html
                .as_ref()
                .and_then(|b| String::from_utf8(b.clone()).ok()),
            image_bytes: call.image_png.clone(),
            file_paths: call.file_paths.clone(),
            source_app: Some("GlazeClip".to_string()),
            source_bundle_id: Some("com.glazeclip.app".to_string()),
            privacy: PrivacyMarkers {
                concealed,
                transient: true,
                auto_generated: true,
                exclude_from_cloud: concealed,
            },
            captured_at_ms: 0,
        });

        state.writes.push(call);
        Ok(())
    }

    fn clear_clipboard(&self) -> Result<(), String> {
        let mut state = self.state.lock().expect("mock clipboard mutex poisoned");
        state.token += 1;
        state.current = None;
        state.clear_count += 1;
        Ok(())
    }

    fn can_direct_paste(&self) -> bool {
        self.state
            .lock()
            .expect("mock clipboard mutex poisoned")
            .direct_paste_allowed
    }

    fn send_paste_shortcut(&self) -> Result<(), String> {
        let mut state = self.state.lock().expect("mock clipboard mutex poisoned");
        if !state.direct_paste_allowed {
            return Err("Accessibility permission required".to_string());
        }
        state.paste_count += 1;
        Ok(())
    }
}
