//! Cross-platform Zero-Config Tailscale Auto-Sync Engine (ADR-042).
//!
//! Runs two lightweight background threads when Tailscale Auto-Sync is enabled:
//! 1. **Listener thread**: blocks in `TcpListener::accept()` on port `49200` (0% idle CPU),
//!    verifies that the incoming IPv4 belongs to the exact same Tailscale `UserID`, runs
//!    the `glazeclip-ts-v1` X25519 + XChaCha20-Poly1305 trust handshake, and executes a
//!    full bidirectional delta + SHA-256 verified image blob exchange.
//! 2. **Discovery & Push worker**: parks on a `Condvar` (zero busy-wait), waking immediately
//!    when local clips/pinboards change (`notify_local_change()`), on manual `sync_now()`, or
//!    every 15 seconds while enabled to discover newly online same-account Tailscale peers.
//!
//! All incoming deltas and downloaded image blobs are delivered to the UI thread via an
//! `mpsc::Receiver<IncomingSyncBatch>` so SQLite writes and Universal Clipboard updates run
//! cleanly through `AppController::apply_remote_sync_batch` with zero lock contention.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use glaze_core::model::ClipKind;
use glaze_storage::{
    BlobManager, HistoryStore, StoredClip, StoredCollection, StoredCollectionItem, SyncChanges,
    SyncPeer,
};
use glaze_sync::{
    query_tailscale_status, recv_message, send_message, sha256_hex, tailscale_connect_client,
    tailscale_connect_server, DeviceIdentity, EncryptedChannel, PeerInfo, SyncClip, SyncCollection,
    SyncCollectionItem, SyncDelta, SyncMessage, TailscalePeer, TailscaleSnapshot,
    DEFAULT_SYNC_PORT,
};
use zeroize::Zeroizing;

/// Maximum clips pushed in a single initial delta when a peer has never synced before.
const INITIAL_SYNC_CLIP_CAP: usize = 200;

/// Maximum image blob size synced over Tailscale (16 MiB).
const MAX_SYNC_BLOB_BYTES: usize = 16 * 1024 * 1024;

/// Periodic Tailscale peer presence & catch-up interval while auto-sync is enabled.
const TAILSCALE_REFRESH_INTERVAL: Duration = Duration::from_secs(15);

/// Per-peer TCP connect timeout over Tailscale.
const DIAL_TIMEOUT: Duration = Duration::from_secs(2);

/// Per-socket I/O timeout during an active sync exchange.
const IO_TIMEOUT: Duration = Duration::from_secs(6);

/// Live status of a same-account Tailscale desktop peer for Settings UI rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncedPeerStatus {
    pub host_name: String,
    pub os: String,
    pub ip: String,
    pub online: bool,
    pub last_sync_at_ms: Option<i64>,
    pub reachable: bool,
}

/// Live Tailscale Auto-Sync snapshot rendered in `Settings → Sync & Updates`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncStatusSnapshot {
    pub enabled: bool,
    pub tailscale_running: bool,
    pub self_host: String,
    pub self_ip: Option<String>,
    pub tailnet_name: String,
    pub listening_port: Option<u16>,
    pub peers: Vec<SyncedPeerStatus>,
    pub last_sync_at_ms: Option<i64>,
}

/// Incoming remote sync delta + verified peer metadata ready to apply on the UI thread.
#[derive(Debug, Clone)]
pub struct IncomingSyncBatch {
    pub peer: SyncPeer,
    pub changes: SyncChanges,
}

struct WorkerWakeState {
    dirty: bool,
    force_refresh: bool,
    enabled: bool,
    shutdown: bool,
}

struct SharedSyncState {
    data_dir: PathBuf,
    device_id: String,
    secret_bytes: Zeroizing<[u8; 32]>,
    port: u16,
    snapshot: Mutex<Option<TailscaleSnapshot>>,
    status: Mutex<SyncStatusSnapshot>,
    peer_last_sync: Mutex<HashMap<Ipv4Addr, i64>>,
    peer_reachable: Mutex<HashMap<Ipv4Addr, bool>>,
    wake_lock: Mutex<WorkerWakeState>,
    wake_cvar: Condvar,
    shutdown: AtomicBool,
    incoming_tx: Mutex<Sender<IncomingSyncBatch>>,
}

/// Cross-platform Tailscale Zero-Config Sync Engine handle owned by macOS/Windows frontends.
pub struct SyncEngine {
    shared: Arc<SharedSyncState>,
    incoming_rx: Receiver<IncomingSyncBatch>,
    _listener_thread: Option<JoinHandle<()>>,
    _worker_thread: Option<JoinHandle<()>>,
}

impl SyncEngine {
    /// Starts the zero-config Tailscale sync engine on `DEFAULT_SYNC_PORT` (`49200`).
    pub fn start(
        data_dir: PathBuf,
        device_id: String,
        secret_b64u: Zeroizing<String>,
        enabled: bool,
    ) -> Result<Self, String> {
        let secret_bytes = DeviceIdentity::parse_secret_key_b64u(&secret_b64u)
            .map_err(|e| format!("invalid persisted device secret: {e}"))?;
        let (tx, rx) = mpsc::channel();

        let shared = Arc::new(SharedSyncState {
            data_dir,
            device_id,
            secret_bytes,
            port: DEFAULT_SYNC_PORT,
            snapshot: Mutex::new(None),
            status: Mutex::new(SyncStatusSnapshot {
                enabled,
                ..SyncStatusSnapshot::default()
            }),
            peer_last_sync: Mutex::new(HashMap::new()),
            peer_reachable: Mutex::new(HashMap::new()),
            wake_lock: Mutex::new(WorkerWakeState {
                dirty: enabled,
                force_refresh: enabled,
                enabled,
                shutdown: false,
            }),
            wake_cvar: Condvar::new(),
            shutdown: AtomicBool::new(false),
            incoming_tx: Mutex::new(tx),
        });

        let listener_shared = Arc::clone(&shared);
        let listener_thread = thread::Builder::new()
            .name("glaze-sync-listen".to_string())
            .spawn(move || run_listener_loop(listener_shared))
            .ok();

        let worker_shared = Arc::clone(&shared);
        let worker_thread = thread::Builder::new()
            .name("glaze-sync-worker".to_string())
            .spawn(move || run_worker_loop(worker_shared))
            .ok();

        Ok(Self {
            shared,
            incoming_rx: rx,
            _listener_thread: listener_thread,
            _worker_thread: worker_thread,
        })
    }

    /// Enables or disables Tailscale Auto-Sync dynamically at runtime.
    pub fn set_enabled(&self, enabled: bool) {
        if let Ok(mut st) = self.shared.status.lock() {
            st.enabled = enabled;
        }
        if let Ok(mut w) = self.shared.wake_lock.lock() {
            w.enabled = enabled;
            if enabled {
                w.force_refresh = true;
                w.dirty = true;
            }
            self.shared.wake_cvar.notify_all();
        }
    }

    /// Wakes the sync worker immediately to push new local clipboard/pinboard changes.
    pub fn notify_local_change(&self) {
        if let Ok(mut w) = self.shared.wake_lock.lock() {
            if w.enabled {
                w.dirty = true;
                self.shared.wake_cvar.notify_all();
            }
        }
    }

    /// Triggers an immediate Tailscale peer discovery refresh and bidirectional sync pass.
    pub fn sync_now(&self) {
        if let Ok(mut w) = self.shared.wake_lock.lock() {
            w.force_refresh = true;
            w.dirty = true;
            self.shared.wake_cvar.notify_all();
        }
    }

    /// Drains all newly received remote sync batches ready to apply on the UI thread.
    pub fn drain_incoming(&self) -> Vec<IncomingSyncBatch> {
        let mut out = Vec::new();
        while let Ok(batch) = self.incoming_rx.try_recv() {
            out.push(batch);
        }
        out
    }

    /// Returns a cloned snapshot of current Tailscale Auto-Sync status for Settings UI.
    pub fn status(&self) -> SyncStatusSnapshot {
        self.shared
            .status
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }
}

impl Drop for SyncEngine {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Relaxed);
        if let Ok(mut w) = self.shared.wake_lock.lock() {
            w.shutdown = true;
            self.shared.wake_cvar.notify_all();
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn make_identity(shared: &SharedSyncState) -> DeviceIdentity {
    DeviceIdentity::from_secret_bytes(&shared.device_id, *shared.secret_bytes)
}

fn bind_sync_listener(port: u16) -> Option<TcpListener> {
    if let Ok(l) = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port)) {
        return Some(l);
    }
    if let Some(snap) = query_tailscale_status() {
        if let Ok(l) = TcpListener::bind(SocketAddr::new(IpAddr::V4(snap.self_node.ipv4), port)) {
            return Some(l);
        }
    }
    None
}

fn run_listener_loop(shared: Arc<SharedSyncState>) {
    let Some(listener) = bind_sync_listener(shared.port) else {
        return;
    };
    let bound_port = listener.local_addr().map(|a| a.port()).ok();
    if let Ok(mut st) = shared.status.lock() {
        st.listening_port = bound_port;
    }

    for incoming in listener.incoming() {
        if shared.shutdown.load(Ordering::Relaxed) {
            break;
        }
        let Ok(stream) = incoming else {
            continue;
        };
        let enabled = shared.wake_lock.lock().map(|w| w.enabled).unwrap_or(false);
        if !enabled {
            continue;
        }
        let shared_conn = Arc::clone(&shared);
        let _ = thread::Builder::new()
            .name("glaze-sync-in".to_string())
            .spawn(move || handle_inbound_connection(shared_conn, stream));
    }
}

fn handle_inbound_connection(shared: Arc<SharedSyncState>, stream: TcpStream) {
    let Ok(peer_addr) = stream.peer_addr() else {
        return;
    };
    let IpAddr::V4(peer_ip) = peer_addr.ip() else {
        return;
    };

    // Verify incoming IP against local Tailscale status (refresh once if not yet cached)
    let mut snapshot = shared.snapshot.lock().ok().and_then(|g| g.clone());
    let mut matched_peer = snapshot
        .as_ref()
        .and_then(|s| s.verify_same_user_peer_ip(peer_ip).cloned());
    if matched_peer.is_none() {
        if let Some(fresh) = query_tailscale_status() {
            matched_peer = fresh.verify_same_user_peer_ip(peer_ip).cloned();
            update_cached_snapshot(&shared, Some(fresh.clone()));
            snapshot = Some(fresh);
        }
    }
    let (Some(snap), Some(ts_peer)) = (snapshot, matched_peer) else {
        // Strict same-Tailscale-account policy: reject unverified peers immediately
        return;
    };

    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    let identity = make_identity(&shared);
    let trust_token = snap.trust_token();
    let Ok((peer_info, mut chan)) = tailscale_connect_server(stream, &identity, &trust_token)
    else {
        return;
    };

    if let Ok((changes, max_ts)) = run_bidirectional_exchange(
        &mut chan,
        &shared.data_dir,
        &shared.device_id,
        &peer_info.device_id,
        false,
    ) {
        record_peer_success(&shared, &ts_peer, &peer_info, changes, max_ts);
    }
}

fn run_worker_loop(shared: Arc<SharedSyncState>) {
    let mut last_ts_refresh = Instant::now() - TAILSCALE_REFRESH_INTERVAL;

    loop {
        let (enabled, force_refresh) = {
            let Ok(mut state) = shared.wake_lock.lock() else {
                return;
            };
            loop {
                if state.shutdown {
                    return;
                }
                if state.dirty || state.force_refresh {
                    let en = state.enabled;
                    let fr = state.force_refresh;
                    state.dirty = false;
                    state.force_refresh = false;
                    break (en, fr);
                }
                if state.enabled {
                    let wait_for = TAILSCALE_REFRESH_INTERVAL
                        .saturating_sub(last_ts_refresh.elapsed())
                        .max(Duration::from_millis(250));
                    let (guard, timeout) = shared
                        .wake_cvar
                        .wait_timeout(state, wait_for)
                        .unwrap_or_else(|e| e.into_inner());
                    state = guard;
                    if state.shutdown {
                        return;
                    }
                    if timeout.timed_out() && state.enabled {
                        let en = state.enabled;
                        break (en, true);
                    }
                } else {
                    // Completely parked (0% CPU) while auto-sync is disabled
                    state = shared
                        .wake_cvar
                        .wait(state)
                        .unwrap_or_else(|e| e.into_inner());
                }
            }
        };

        if !enabled {
            continue;
        }

        // Refresh local Tailscale peer snapshot periodically or on manual Sync Now
        let snapshot = if force_refresh || last_ts_refresh.elapsed() >= TAILSCALE_REFRESH_INTERVAL {
            last_ts_refresh = Instant::now();
            let fresh = query_tailscale_status();
            update_cached_snapshot(&shared, fresh.clone());
            fresh
        } else {
            shared.snapshot.lock().ok().and_then(|g| g.clone())
        };

        let Some(snap) = snapshot else {
            continue;
        };

        let trust_token = snap.trust_token();
        let identity = make_identity(&shared);

        for peer in snap.online_peers() {
            if shared.shutdown.load(Ordering::Relaxed) {
                return;
            }
            let addr = SocketAddr::new(IpAddr::V4(peer.ipv4), shared.port);
            let Ok(stream) = TcpStream::connect_timeout(&addr, DIAL_TIMEOUT) else {
                mark_peer_reachable(&shared, peer.ipv4, false);
                continue;
            };
            let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
            let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

            let Ok((peer_info, mut chan)) =
                tailscale_connect_client(stream, &identity, &trust_token)
            else {
                mark_peer_reachable(&shared, peer.ipv4, false);
                continue;
            };

            match run_bidirectional_exchange(
                &mut chan,
                &shared.data_dir,
                &shared.device_id,
                &peer_info.device_id,
                true,
            ) {
                Ok((changes, max_ts)) => {
                    record_peer_success(&shared, peer, &peer_info, changes, max_ts);
                }
                Err(_) => {
                    mark_peer_reachable(&shared, peer.ipv4, false);
                }
            }
        }
    }
}

fn update_cached_snapshot(shared: &SharedSyncState, snap: Option<TailscaleSnapshot>) {
    if let Ok(mut slot) = shared.snapshot.lock() {
        *slot = snap.clone();
    }
    rebuild_status(shared, snap.as_ref());
}

fn mark_peer_reachable(shared: &SharedSyncState, ip: Ipv4Addr, reachable: bool) {
    if let Ok(mut map) = shared.peer_reachable.lock() {
        map.insert(ip, reachable);
    }
    let snap = shared.snapshot.lock().ok().and_then(|g| g.clone());
    rebuild_status(shared, snap.as_ref());
}

fn record_peer_success(
    shared: &SharedSyncState,
    ts_peer: &TailscalePeer,
    peer_info: &PeerInfo,
    changes: SyncChanges,
    max_ts: Option<i64>,
) {
    let ts_now = now_ms();
    if let Ok(mut map) = shared.peer_last_sync.lock() {
        map.insert(ts_peer.ipv4, ts_now);
    }
    if let Ok(mut map) = shared.peer_reachable.lock() {
        map.insert(ts_peer.ipv4, true);
    }
    let snap = shared.snapshot.lock().ok().and_then(|g| g.clone());
    rebuild_status(shared, snap.as_ref());

    let endpoints = vec![format!("{}:{}", ts_peer.ipv4, shared.port)];
    let endpoints_json = serde_json::to_string(&endpoints).unwrap_or_else(|_| "[]".to_string());
    let sync_peer = SyncPeer {
        device_id: peer_info.device_id.clone(),
        name: ts_peer.host_name.clone(),
        pubkey_b64: peer_info.public_key_b64u(),
        endpoints_json,
        last_sync_at: Some(ts_now),
        last_cursor_ts: max_ts.or(Some(ts_now)),
    };

    if let Ok(tx) = shared.incoming_tx.lock() {
        let _ = tx.send(IncomingSyncBatch {
            peer: sync_peer,
            changes,
        });
    }
}

fn rebuild_status(shared: &SharedSyncState, snap: Option<&TailscaleSnapshot>) {
    let last_map = shared
        .peer_last_sync
        .lock()
        .map(|m| m.clone())
        .unwrap_or_default();
    let reach_map = shared
        .peer_reachable
        .lock()
        .map(|m| m.clone())
        .unwrap_or_default();
    let latest_any = last_map.values().copied().max();

    if let Ok(mut st) = shared.status.lock() {
        if let Some(s) = snap {
            st.tailscale_running = true;
            st.self_host = s.self_node.host_name.clone();
            st.self_ip = Some(s.self_node.ipv4.to_string());
            st.tailnet_name = s.self_node.tailnet_name.clone();
            st.peers = s
                .same_user_peers
                .iter()
                .map(|p| SyncedPeerStatus {
                    host_name: p.host_name.clone(),
                    os: p.os.clone(),
                    ip: p.ipv4.to_string(),
                    online: p.online,
                    last_sync_at_ms: last_map.get(&p.ipv4).copied(),
                    reachable: reach_map.get(&p.ipv4).copied().unwrap_or(false),
                })
                .collect();
        } else {
            st.tailscale_running = false;
            st.self_ip = None;
            st.peers.clear();
        }
        st.last_sync_at_ms = latest_any;
    }
}

/// Runs a complete two-way encrypted delta + SHA-256 verified image blob exchange over `chan`.
///
/// - When `is_initiator == true` (client): sends local delta first (Phase A), then receives remote delta (Phase B).
/// - When `is_initiator == false` (server): receives remote delta first (Phase A), then sends local delta (Phase B).
pub fn run_bidirectional_exchange(
    chan: &mut EncryptedChannel,
    data_dir: &Path,
    local_device_id: &str,
    peer_device_id: &str,
    is_initiator: bool,
) -> Result<(SyncChanges, Option<i64>), String> {
    let history = HistoryStore::open(data_dir.join("history.db"))
        .map_err(|e| format!("sync open history.db failed: {e}"))?;
    let blobs = BlobManager::new(data_dir.join("blobs"))
        .map_err(|e| format!("sync open blobs failed: {e}"))?;

    let since_ts = history
        .list_sync_peers()
        .ok()
        .and_then(|peers| {
            peers
                .into_iter()
                .find(|p| p.device_id == peer_device_id)
                .and_then(|p| p.last_cursor_ts)
        })
        .unwrap_or(0);

    let outgoing = build_outgoing_delta(&history, local_device_id, since_ts)?;

    if is_initiator {
        send_delta_and_serve_blobs(chan, &blobs, outgoing)?;
        receive_delta_and_fetch_blobs(chan, &blobs)
    } else {
        let received = receive_delta_and_fetch_blobs(chan, &blobs)?;
        send_delta_and_serve_blobs(chan, &blobs, outgoing)?;
        Ok(received)
    }
}

fn build_outgoing_delta(
    history: &HistoryStore,
    local_device_id: &str,
    since_ts: i64,
) -> Result<SyncDelta, String> {
    // Rewind cursor slightly (5s) for clock skew tolerance; LWW makes re-sending idempotent.
    let safe_since = since_ts.saturating_sub(5_000);
    let mut changes = history
        .export_changes_since(safe_since)
        .map_err(|e| format!("export_changes_since failed: {e}"))?;

    // Cap very large first-time syncs to the newest 200 clips so initial connect finishes fast
    if since_ts == 0 && changes.clips.len() > INITIAL_SYNC_CLIP_CAP {
        let drop_n = changes.clips.len() - INITIAL_SYNC_CLIP_CAP;
        changes.clips.drain(0..drop_n);
    }

    let clips = changes
        .clips
        .into_iter()
        .map(|sc| SyncClip {
            clip: sc.clip,
            origin_device_id: sc.device_id,
            deleted_at_ms: sc.deleted_at,
            title: sc.title,
        })
        .collect();

    let collections = changes
        .collections
        .into_iter()
        .map(|sc| SyncCollection {
            collection: sc.collection,
            origin_device_id: sc.device_id,
            deleted_at_ms: sc.deleted_at,
        })
        .collect();

    let collection_items = changes
        .collection_items
        .into_iter()
        .map(|si| SyncCollectionItem {
            item: si.item,
            origin_device_id: si.device_id,
            updated_at_ms: si.updated_at,
            deleted_at_ms: si.deleted_at,
        })
        .collect();

    Ok(SyncDelta {
        sender_device_id: local_device_id.to_string(),
        clips,
        collections,
        collection_items,
    })
}

fn send_delta_and_serve_blobs(
    chan: &mut EncryptedChannel,
    blobs: &BlobManager,
    delta: SyncDelta,
) -> Result<(), String> {
    send_message(chan, &SyncMessage::Delta(delta))
        .map_err(|e| format!("send delta failed: {e}"))?;

    loop {
        let msg = recv_message(chan).map_err(|e| format!("recv ack/blob req failed: {e}"))?;
        match msg {
            SyncMessage::BlobRequest { sha256 } => {
                let data_b64 = blobs
                    .read_blob(&sha256)
                    .ok()
                    .filter(|bytes| bytes.len() <= MAX_SYNC_BLOB_BYTES)
                    .map(|bytes| BASE64_STD.encode(bytes));
                send_message(chan, &SyncMessage::BlobResponse { sha256, data_b64 })
                    .map_err(|e| format!("send blob response failed: {e}"))?;
            }
            SyncMessage::DeltaAck { .. } => return Ok(()),
            other => {
                return Err(format!(
                    "unexpected sync message during send phase: {other:?}"
                ));
            }
        }
    }
}

fn receive_delta_and_fetch_blobs(
    chan: &mut EncryptedChannel,
    blobs: &BlobManager,
) -> Result<(SyncChanges, Option<i64>), String> {
    let msg = recv_message(chan).map_err(|e| format!("recv delta failed: {e}"))?;
    let SyncMessage::Delta(delta) = msg else {
        return Err(format!("expected SyncMessage::Delta, got {msg:?}"));
    };

    let mut max_ts: Option<i64> = None;
    let mut stored_clips = Vec::with_capacity(delta.clips.len());

    for sc in delta.clips {
        let eff_ts = sc.effective_updated_at_ms();
        max_ts = Some(max_ts.map_or(eff_ts, |m| m.max(eff_ts)));

        let mut blob_path = None;
        let mut raw_blob_path = None;
        let mut raw_mime = None;
        let mut thumb_path = None;

        // Fetch image payload bytes on-demand if not already cached in local BlobManager
        if sc.deleted_at_ms.is_none() && sc.clip.kind == ClipKind::Image {
            let hash = sc.clip.content_hash.clone();
            let existing = blobs.blob_path(&hash).ok().filter(|p| p.exists());
            let bytes_opt = if let Some(existing_path) = existing {
                std::fs::read(&existing_path).ok()
            } else {
                send_message(
                    chan,
                    &SyncMessage::BlobRequest {
                        sha256: hash.clone(),
                    },
                )
                .map_err(|e| format!("send blob request failed: {e}"))?;
                let resp =
                    recv_message(chan).map_err(|e| format!("recv blob response failed: {e}"))?;
                match resp {
                    SyncMessage::BlobResponse {
                        sha256,
                        data_b64: Some(b64),
                    } if sha256 == hash => BASE64_STD
                        .decode(b64)
                        .ok()
                        .filter(|b| b.len() <= MAX_SYNC_BLOB_BYTES && sha256_hex(b) == hash),
                    _ => None,
                }
            };

            if let Some(bytes) = bytes_opt {
                if let Ok(bp) = blobs.write_blob(&hash, &bytes) {
                    let bp_str = bp.to_string_lossy().into_owned();
                    blob_path = Some(bp_str.clone());
                    raw_blob_path = Some(bp_str);
                    raw_mime = Some("image/png".to_string());
                }
                if let Ok((tp, _, _)) = blobs.ensure_retina_thumbnail_png(&hash, &bytes) {
                    thumb_path = Some(tp.to_string_lossy().into_owned());
                }
            }
        }

        stored_clips.push(StoredClip {
            clip: sc.clip,
            title: sc.title,
            blob_path,
            raw_blob_path,
            raw_mime,
            thumb_path,
            link_title: None,
            link_description: None,
            favicon_path: None,
            device_id: sc.origin_device_id,
            deleted_at: sc.deleted_at_ms,
        });
    }

    let stored_collections: Vec<StoredCollection> = delta
        .collections
        .into_iter()
        .map(|sc| {
            let eff_ts = sc.effective_updated_at_ms();
            max_ts = Some(max_ts.map_or(eff_ts, |m| m.max(eff_ts)));
            StoredCollection {
                collection: sc.collection,
                device_id: sc.origin_device_id,
                deleted_at: sc.deleted_at_ms,
            }
        })
        .collect();

    let stored_items: Vec<StoredCollectionItem> = delta
        .collection_items
        .into_iter()
        .map(|si| {
            let eff_ts = si.effective_updated_at_ms();
            max_ts = Some(max_ts.map_or(eff_ts, |m| m.max(eff_ts)));
            StoredCollectionItem {
                item: si.item,
                updated_at: si.updated_at_ms,
                device_id: si.origin_device_id,
                deleted_at: si.deleted_at_ms,
            }
        })
        .collect();

    let applied_count = stored_clips.len() + stored_collections.len() + stored_items.len();
    send_message(
        chan,
        &SyncMessage::DeltaAck {
            applied: applied_count,
            ignored: 0,
        },
    )
    .map_err(|e| format!("send delta ack failed: {e}"))?;

    Ok((
        SyncChanges {
            clips: stored_clips,
            collections: stored_collections,
            collection_items: stored_items,
        },
        max_ts,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::{clip_origin_os, AppController, ClipOriginOs};
    use glaze_clipboard::{ClipboardBackend, MockClipboardBackend};
    use glaze_core::model::RawClipboardPayload;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "glazeclip_sync_test_{label}_{}_{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn tiny_png() -> Vec<u8> {
        // Minimal valid 1x1 red RGBA PNG (67 bytes)
        vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99,
            0x3D, 0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ]
    }

    #[test]
    fn bidirectional_tailscale_exchange_syncs_text_images_and_universal_clipboard() {
        let dir_mac = temp_dir("mac");
        let dir_win = temp_dir("win");

        let mut mac_ctrl = AppController::open(&dir_mac).unwrap();
        let mut win_ctrl = AppController::open(&dir_win).unwrap();
        // Force distinct OS-prefixed device IDs to test cross-OS badges & Universal Clipboard
        mac_ctrl.device_id = "macos-1111222233334444".to_string();
        win_ctrl.device_id = "windows-aaaabbbbccccdddd".to_string();

        // Mac copies text + a screenshot PNG
        mac_ctrl
            .ingest_clipboard_payload(
                &RawClipboardPayload {
                    plain_text: Some("hello from macbook".to_string()),
                    source_app: Some("Notes".to_string()),
                    ..RawClipboardPayload::default()
                },
                Instant::now(),
            )
            .unwrap();
        let png_bytes = tiny_png();
        mac_ctrl
            .ingest_clipboard_payload(
                &RawClipboardPayload {
                    image_bytes: Some(png_bytes.clone()),
                    source_app: Some("Preview".to_string()),
                    ..RawClipboardPayload::default()
                },
                Instant::now(),
            )
            .unwrap();

        // Windows copies a text clip
        win_ctrl
            .ingest_clipboard_payload(
                &RawClipboardPayload {
                    plain_text: Some("hello from windows pc".to_string()),
                    source_app: Some("Notepad".to_string()),
                    ..RawClipboardPayload::default()
                },
                Instant::now(),
            )
            .unwrap();

        let mac_id_crypto = DeviceIdentity::generate(&mac_ctrl.device_id).unwrap();
        let win_id_crypto = DeviceIdentity::generate(&win_ctrl.device_id).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let token = "ts:6801320090601502:test.tailnet".to_string();

        let srv_dir = dir_mac.clone();
        let srv_dev = mac_ctrl.device_id.clone();
        let srv_tok = token.clone();
        let server_handle = thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let (peer, mut chan) = tailscale_connect_server(s, &mac_id_crypto, &srv_tok).unwrap();
            let (changes, _) =
                run_bidirectional_exchange(&mut chan, &srv_dir, &srv_dev, &peer.device_id, false)
                    .unwrap();
            changes
        });

        let c = TcpStream::connect(addr).unwrap();
        let (mac_peer, mut c_chan) = tailscale_connect_client(c, &win_id_crypto, &token).unwrap();
        let (win_received, _) = run_bidirectional_exchange(
            &mut c_chan,
            &dir_win,
            &win_ctrl.device_id,
            &mac_peer.device_id,
            true,
        )
        .unwrap();
        let mac_received = server_handle.join().unwrap();

        // Apply on both sides with Universal Clipboard ON
        let mac_cb = MockClipboardBackend::new();
        let win_cb = MockClipboardBackend::new();
        let mac_res = mac_ctrl
            .apply_remote_sync_batch(&mac_received, None, Some(&mac_cb))
            .unwrap()
            .unwrap();
        assert_eq!(mac_res.0, ClipOriginOs::Windows);
        assert_eq!(mac_res.1, 1);
        assert_eq!(
            mac_cb.read_current().unwrap().plain_text.as_deref(),
            Some("hello from windows pc")
        );

        let win_res = win_ctrl
            .apply_remote_sync_batch(&win_received, None, Some(&win_cb))
            .unwrap()
            .unwrap();
        assert_eq!(win_res.0, ClipOriginOs::MacOs);
        assert_eq!(win_res.1, 2);

        // Verify Windows received the image blob + generated a Retina thumbnail locally
        let synced_img = win_ctrl
            .visible_clips
            .iter()
            .find(|c| c.clip.kind == ClipKind::Image)
            .expect("Windows should have synced image clip");
        assert!(synced_img
            .blob_path
            .as_deref()
            .is_some_and(|p| Path::new(p).exists()));
        assert!(synced_img
            .thumb_path
            .as_deref()
            .is_some_and(|p| Path::new(p).exists()));
        assert_eq!(
            clip_origin_os(&synced_img.device_id, &win_ctrl.device_id),
            (ClipOriginOs::MacOs, true)
        );

        // Verify Mac sees Windows origin badge on the synced Windows clip
        let synced_win_clip = mac_ctrl
            .visible_clips
            .iter()
            .find(|c| c.clip.text_content.as_deref() == Some("hello from windows pc"))
            .expect("Mac should have synced Windows clip");
        assert_eq!(
            clip_origin_os(&synced_win_clip.device_id, &mac_ctrl.device_id),
            (ClipOriginOs::Windows, true)
        );

        let _ = std::fs::remove_dir_all(&dir_mac);
        let _ = std::fs::remove_dir_all(&dir_win);
    }
}
