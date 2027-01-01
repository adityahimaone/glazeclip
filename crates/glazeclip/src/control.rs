//! Local control: lets another app of the same user pin a clip or put it on the clipboard (ADR-044).
//!
//! Off by default. A listener on `127.0.0.1` with a fresh port and token per start, written to
//! `control.json` in the data directory. One JSON line in, one JSON line out. It can not read
//! clips, and it never reaches the Vault. Requests are carried out on the UI thread, which polls
//! [`LocalControl::drain`].

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::Deserialize;

pub const CONTROL_FILE: &str = "control.json";
const MAX_LINE: u64 = 4096;
const IO_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a caller waits for the UI thread. A request older than this is not carried out.
const WAIT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlAction {
    Pin { id: String, pinned: bool },
    Copy { id: String },
}

/// One request waiting for the UI thread. Answer it with [`ControlRequest::answer`].
#[derive(Debug)]
pub struct ControlRequest {
    pub action: ControlAction,
    deadline: Instant,
    reply: Sender<Result<(), &'static str>>,
}

impl ControlRequest {
    /// The caller has given up, so the request must not be carried out any more.
    pub fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }

    pub fn answer(self, result: Result<(), &'static str>) {
        let _ = self.reply.send(result);
    }
}

#[derive(Deserialize)]
struct Line {
    token: String,
    op: String,
    id: String,
    #[serde(default)]
    pinned: Option<bool>,
}

pub struct LocalControl {
    file: PathBuf,
    port: u16,
    stop: Arc<AtomicBool>,
    rx: Receiver<ControlRequest>,
    thread: Option<JoinHandle<()>>,
}

impl LocalControl {
    pub fn start(data_dir: &Path) -> Result<Self, String> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let mut raw = [0u8; 32];
        getrandom::getrandom(&mut raw).map_err(|e| e.to_string())?;
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
        let file = data_dir.join(CONTROL_FILE);
        write_private(
            &file,
            serde_json::json!({ "port": port, "token": token })
                .to_string()
                .as_bytes(),
        )
        .map_err(|e| format!("control.json: {e}"))?;

        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let seen = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("glaze-control".to_string())
            .spawn(move || {
                // One at a time: the only callers are the owner's own tools.
                for stream in listener.incoming() {
                    if seen.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Ok(stream) = stream {
                        serve(stream, &token, &tx);
                    }
                }
            })
            .map_err(|e| e.to_string())?;

        Ok(Self {
            file,
            port,
            stop,
            rx,
            thread: Some(thread),
        })
    }

    /// Requests that arrived since the last call.
    pub fn drain(&self) -> Vec<ControlRequest> {
        self.rx.try_iter().collect()
    }
}

impl Drop for LocalControl {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = std::fs::remove_file(&self.file);
        // Wake the blocked accept.
        let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Readable by this user only. On Windows the profile folder already is.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(bytes)
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

fn serve(mut stream: TcpStream, token: &str, tx: &Sender<ControlRequest>) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let mut line = String::new();
    if BufReader::new((&stream).take(MAX_LINE))
        .read_line(&mut line)
        .is_err()
    {
        return;
    }
    let result = handle(&line, token, tx);
    let answer = match result {
        Ok(()) => serde_json::json!({ "ok": true }),
        Err(code) => serde_json::json!({ "error": code }),
    };
    let _ = writeln!(stream, "{answer}");
}

fn handle(line: &str, token: &str, tx: &Sender<ControlRequest>) -> Result<(), &'static str> {
    let line: Line = serde_json::from_str(line).map_err(|_| "bad_request")?;
    if !same(&line.token, token) {
        return Err("unauthorized");
    }
    if line.id.is_empty() || line.id.len() > 200 {
        return Err("bad_request");
    }
    let action = match (line.op.as_str(), line.pinned) {
        ("pin", Some(pinned)) => ControlAction::Pin {
            id: line.id,
            pinned,
        },
        ("copy", _) => ControlAction::Copy { id: line.id },
        _ => return Err("bad_request"),
    };
    let (reply, answer) = mpsc::channel();
    tx.send(ControlRequest {
        action,
        deadline: Instant::now() + WAIT,
        reply,
    })
    .map_err(|_| "unavailable")?;
    answer.recv_timeout(WAIT).map_err(|_| "busy")?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(port: u16, body: serde_json::Value) -> String {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        writeln!(stream, "{body}").unwrap();
        let mut out = String::new();
        BufReader::new(stream).read_line(&mut out).unwrap();
        out.trim().to_string()
    }

    #[test]
    fn only_the_token_holder_reaches_the_ui_thread() {
        let dir = std::env::temp_dir().join(format!("glaze_control_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let control = LocalControl::start(&dir).unwrap();
        let file: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join(CONTROL_FILE)).unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(CONTROL_FILE))
                .unwrap()
                .permissions();
            assert_eq!(mode.mode() & 0o777, 0o600);
        }
        let port = file["port"].as_u64().unwrap() as u16;
        let token = file["token"].as_str().unwrap().to_string();

        let wrong = ask(port, serde_json::json!({"token":"x","op":"copy","id":"a"}));
        assert_eq!(wrong, r#"{"error":"unauthorized"}"#);
        let unknown = ask(
            port,
            serde_json::json!({"token":token,"op":"read","id":"a"}),
        );
        assert_eq!(unknown, r#"{"error":"bad_request"}"#);
        assert!(control.drain().is_empty());

        let caller = thread::spawn(move || {
            ask(
                port,
                serde_json::json!({"token":token,"op":"pin","id":"c1","pinned":true}),
            )
        });
        let request = loop {
            if let Some(r) = control.drain().pop() {
                break r;
            }
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(
            request.action,
            ControlAction::Pin {
                id: "c1".into(),
                pinned: true
            }
        );
        assert!(!request.expired());
        request.answer(Ok(()));
        assert_eq!(caller.join().unwrap(), r#"{"ok":true}"#);

        drop(control);
        assert!(!dir.join(CONTROL_FILE).exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
