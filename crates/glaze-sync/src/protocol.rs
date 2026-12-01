//! Delta sync protocol, LWW conflict resolution, loop prevention, and SHA-256 verified blob transfer.
//!
//! **Vault items are NEVER represented in or transmitted by this protocol.**

use std::collections::{HashMap, HashSet};

use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use glaze_core::model::{Clip, Collection, CollectionItem};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::SyncError;
use crate::transport::EncryptedChannel;

/// Syncable clip record with LWW metadata and optional tombstone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncClip {
    pub clip: Clip,
    pub origin_device_id: String,
    pub deleted_at_ms: Option<i64>,
    #[serde(default)]
    pub title: Option<String>,
}

impl SyncClip {
    /// Effective LWW timestamp (maximum of `clip.updated_at_ms` and `deleted_at_ms`).
    pub fn effective_updated_at_ms(&self) -> i64 {
        self.deleted_at_ms
            .map_or(self.clip.updated_at_ms, |d| self.clip.updated_at_ms.max(d))
    }
}

/// Syncable collection record with LWW metadata and optional tombstone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncCollection {
    pub collection: Collection,
    pub origin_device_id: String,
    pub deleted_at_ms: Option<i64>,
}

impl SyncCollection {
    pub fn effective_updated_at_ms(&self) -> i64 {
        self.deleted_at_ms
            .map_or(self.collection.updated_at_ms, |d| {
                self.collection.updated_at_ms.max(d)
            })
    }
}

/// Syncable collection-item membership record with LWW metadata and optional tombstone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncCollectionItem {
    pub item: CollectionItem,
    pub origin_device_id: String,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

impl SyncCollectionItem {
    pub fn effective_updated_at_ms(&self) -> i64 {
        self.deleted_at_ms
            .map_or(self.updated_at_ms, |d| self.updated_at_ms.max(d))
    }
}

/// Delta payload exchanged between paired peers.
///
/// Only `clips`, `collections`, and `collection_items` are synced; Vault is NEVER included.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncDelta {
    pub sender_device_id: String,
    pub clips: Vec<SyncClip>,
    pub collections: Vec<SyncCollection>,
    pub collection_items: Vec<SyncCollectionItem>,
}

/// Wire protocol messages exchanged over an `EncryptedChannel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SyncMessage {
    Delta(SyncDelta),
    DeltaAck {
        applied: usize,
        ignored: usize,
    },
    BlobRequest {
        sha256: String,
    },
    BlobResponse {
        sha256: String,
        data_b64: Option<String>,
    },
}

/// Outcome of applying a `SyncDelta` to a `SyncStore`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ApplyStats {
    pub applied: usize,
    pub ignored: usize,
}

/// Last-Write-Wins comparison by `(updated_at_ms, device_id)`.
pub fn lww_wins(
    incoming_updated_at: i64,
    incoming_device_id: &str,
    existing_updated_at: i64,
    existing_device_id: &str,
) -> bool {
    (incoming_updated_at, incoming_device_id) > (existing_updated_at, existing_device_id)
}

/// Computes lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// In-memory sync state with LWW conflict resolution, origin+hash loop prevention, and verified blob store.
#[derive(Debug, Clone)]
pub struct SyncStore {
    pub local_device_id: String,
    pub clips: HashMap<String, SyncClip>,
    pub collections: HashMap<String, SyncCollection>,
    pub collection_items: HashMap<(String, String), SyncCollectionItem>,
    pub blobs: HashMap<String, Vec<u8>>,
    seen_origin_hashes: HashSet<(String, String)>,
}

impl SyncStore {
    pub fn new(local_device_id: impl Into<String>) -> Self {
        Self {
            local_device_id: local_device_id.into(),
            clips: HashMap::new(),
            collections: HashMap::new(),
            collection_items: HashMap::new(),
            blobs: HashMap::new(),
            seen_origin_hashes: HashSet::new(),
        }
    }

    /// Inserts or updates a local clip and records its `(origin_device_id, content_hash)` for loop prevention.
    pub fn upsert_local_clip(&mut self, clip: Clip) {
        let key = (self.local_device_id.clone(), clip.content_hash.clone());
        self.seen_origin_hashes.insert(key);
        let id = clip.id.clone();
        self.clips.insert(
            id,
            SyncClip {
                clip,
                origin_device_id: self.local_device_id.clone(),
                deleted_at_ms: None,
                title: None,
            },
        );
    }

    /// Marks a local clip as tombstoned at `deleted_at_ms`.
    pub fn tombstone_local_clip(&mut self, clip_id: &str, deleted_at_ms: i64) -> bool {
        if let Some(entry) = self.clips.get_mut(clip_id) {
            entry.deleted_at_ms = Some(deleted_at_ms);
            entry.origin_device_id = self.local_device_id.clone();
            true
        } else {
            false
        }
    }

    /// Inserts a blob into the store keyed by its lowercase hex SHA-256.
    pub fn put_blob(&mut self, bytes: Vec<u8>) -> String {
        let hash = sha256_hex(&bytes);
        self.blobs.insert(hash.clone(), bytes);
        hash
    }

    /// Builds a `SyncDelta` containing all local/known records.
    pub fn build_delta(&self) -> SyncDelta {
        SyncDelta {
            sender_device_id: self.local_device_id.clone(),
            clips: self.clips.values().cloned().collect(),
            collections: self.collections.values().cloned().collect(),
            collection_items: self.collection_items.values().cloned().collect(),
        }
    }

    /// Applies an incoming `SyncDelta` using LWW `(updated_at_ms, device_id)` and loop prevention.
    pub fn apply_delta(&mut self, delta: SyncDelta) -> ApplyStats {
        let mut stats = ApplyStats::default();

        for incoming in delta.clips {
            let loop_key = (
                incoming.origin_device_id.clone(),
                incoming.clip.content_hash.clone(),
            );
            // Loop prevention: ignore echoed non-tombstone clips originated by ourselves with same hash.
            if incoming.origin_device_id == self.local_device_id
                && incoming.deleted_at_ms.is_none()
                && self.seen_origin_hashes.contains(&loop_key)
            {
                stats.ignored += 1;
                continue;
            }

            let should_apply = match self.clips.get(&incoming.clip.id) {
                None => true,
                Some(existing) => lww_wins(
                    incoming.effective_updated_at_ms(),
                    &incoming.origin_device_id,
                    existing.effective_updated_at_ms(),
                    &existing.origin_device_id,
                ),
            };

            if should_apply {
                self.seen_origin_hashes.insert(loop_key);
                self.clips.insert(incoming.clip.id.clone(), incoming);
                stats.applied += 1;
            } else {
                stats.ignored += 1;
            }
        }

        for incoming in delta.collections {
            let should_apply = match self.collections.get(&incoming.collection.id) {
                None => true,
                Some(existing) => lww_wins(
                    incoming.effective_updated_at_ms(),
                    &incoming.origin_device_id,
                    existing.effective_updated_at_ms(),
                    &existing.origin_device_id,
                ),
            };
            if should_apply {
                self.collections
                    .insert(incoming.collection.id.clone(), incoming);
                stats.applied += 1;
            } else {
                stats.ignored += 1;
            }
        }

        for incoming in delta.collection_items {
            let key = (
                incoming.item.collection_id.clone(),
                incoming.item.clip_id.clone(),
            );
            let should_apply = match self.collection_items.get(&key) {
                None => true,
                Some(existing) => lww_wins(
                    incoming.effective_updated_at_ms(),
                    &incoming.origin_device_id,
                    existing.effective_updated_at_ms(),
                    &existing.origin_device_id,
                ),
            };
            if should_apply {
                self.collection_items.insert(key, incoming);
                stats.applied += 1;
            } else {
                stats.ignored += 1;
            }
        }

        stats
    }

    /// Stores a received blob after verifying its SHA-256 digest matches `expected_sha256`.
    pub fn store_verified_blob(
        &mut self,
        expected_sha256: &str,
        bytes: Vec<u8>,
    ) -> Result<(), SyncError> {
        let actual = sha256_hex(&bytes);
        if actual != expected_sha256.to_ascii_lowercase() {
            return Err(SyncError::BlobHashMismatch {
                expected: expected_sha256.to_string(),
                actual,
            });
        }
        self.blobs.insert(actual, bytes);
        Ok(())
    }
}

/// Sends a `SyncMessage` over an `EncryptedChannel`.
pub fn send_message(channel: &mut EncryptedChannel, msg: &SyncMessage) -> Result<(), SyncError> {
    let bytes = serde_json::to_vec(msg)
        .map_err(|e| SyncError::Protocol(format!("serialize sync message: {e}")))?;
    channel.send_frame(&bytes)
}

/// Receives a `SyncMessage` from an `EncryptedChannel`.
pub fn recv_message(channel: &mut EncryptedChannel) -> Result<SyncMessage, SyncError> {
    let bytes = channel.recv_frame()?;
    serde_json::from_slice(&bytes)
        .map_err(|e| SyncError::Protocol(format!("deserialize sync message: {e}")))
}

/// Requests a blob by SHA-256 over `channel`, verifies the returned bytes, and stores it in `store`.
pub fn fetch_blob(
    channel: &mut EncryptedChannel,
    store: &mut SyncStore,
    sha256: &str,
) -> Result<Option<Vec<u8>>, SyncError> {
    send_message(
        channel,
        &SyncMessage::BlobRequest {
            sha256: sha256.to_string(),
        },
    )?;
    match recv_message(channel)? {
        SyncMessage::BlobResponse {
            sha256: resp_hash,
            data_b64: Some(b64),
        } => {
            if !resp_hash.eq_ignore_ascii_case(sha256) {
                return Err(SyncError::BlobHashMismatch {
                    expected: sha256.to_string(),
                    actual: resp_hash,
                });
            }
            let bytes = BASE64_STD
                .decode(&b64)
                .map_err(|e| SyncError::Protocol(format!("invalid blob base64: {e}")))?;
            store.store_verified_blob(sha256, bytes.clone())?;
            Ok(Some(bytes))
        }
        SyncMessage::BlobResponse { data_b64: None, .. } => Ok(None),
        other => Err(SyncError::Protocol(format!(
            "unexpected response to BlobRequest: {other:?}"
        ))),
    }
}

/// Handles a single incoming `SyncMessage` on a peer channel and sends the corresponding response.
pub fn handle_message(
    channel: &mut EncryptedChannel,
    store: &mut SyncStore,
    msg: SyncMessage,
) -> Result<(), SyncError> {
    match msg {
        SyncMessage::Delta(delta) => {
            let stats = store.apply_delta(delta);
            send_message(
                channel,
                &SyncMessage::DeltaAck {
                    applied: stats.applied,
                    ignored: stats.ignored,
                },
            )
        }
        SyncMessage::BlobRequest { sha256 } => {
            let data_b64 = store
                .blobs
                .get(&sha256.to_ascii_lowercase())
                .map(|b| BASE64_STD.encode(b));
            send_message(channel, &SyncMessage::BlobResponse { sha256, data_b64 })
        }
        SyncMessage::DeltaAck { .. } | SyncMessage::BlobResponse { .. } => Ok(()),
    }
}
