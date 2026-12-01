//! Local-first SQLite clipboard history store (`history.db`, ADR-005).
//!
//! Features:
//! - WAL mode + foreign keys ON
//! - FTS5 external-content index (`clips_fts`) with tombstone-aware triggers
//! - Tombstone-reviving re-copy upsert on `hash`
//! - Soft-delete + `undo_last_delete()` stack
//! - Retention pruner (`prune_unpinned`) preserving pinned and collection clips
//! - Hybrid FTS5 + `glaze_core::search::score_fuzzy` search
//! - LWW `(updated_at, device_id)` delta sync export/apply

use std::collections::HashSet;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use glaze_core::model::{Clip, ClipFilter, ClipKind, Collection, CollectionItem, DateFilter};
use glaze_core::search::score_fuzzy;
use rusqlite::{params, types::Value, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::Result;

/// Default maximum number of unpinned, non-collection clips retained by `prune_unpinned`.
pub const DEFAULT_MAX_UNPINNED: usize = 1_000;

/// Full stored representation of a clip row in `history.db`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredClip {
    pub clip: Clip,
    pub title: Option<String>,
    pub blob_path: Option<String>,
    pub raw_blob_path: Option<String>,
    pub raw_mime: Option<String>,
    pub thumb_path: Option<String>,
    #[serde(default)]
    pub link_title: Option<String>,
    #[serde(default)]
    pub link_description: Option<String>,
    #[serde(default)]
    pub favicon_path: Option<String>,
    pub device_id: String,
    pub deleted_at: Option<i64>,
}

impl StoredClip {
    /// Wraps a `glaze_core::model::Clip` with storage metadata.
    pub fn from_clip(clip: Clip, device_id: impl Into<String>) -> Self {
        Self {
            clip,
            title: None,
            blob_path: None,
            raw_blob_path: None,
            raw_mime: None,
            thumb_path: None,
            link_title: None,
            link_description: None,
            favicon_path: None,
            device_id: device_id.into(),
            deleted_at: None,
        }
    }
}

/// Full stored representation of a collection row in `history.db`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredCollection {
    pub collection: Collection,
    pub device_id: String,
    pub deleted_at: Option<i64>,
}

impl StoredCollection {
    pub fn from_collection(collection: Collection, device_id: impl Into<String>) -> Self {
        Self {
            collection,
            device_id: device_id.into(),
            deleted_at: None,
        }
    }
}

/// Full stored representation of a `collection_items` row in `history.db`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredCollectionItem {
    pub item: CollectionItem,
    pub updated_at: i64,
    pub device_id: String,
    pub deleted_at: Option<i64>,
}

/// Sync peer metadata stored in `sync_peers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPeer {
    pub device_id: String,
    pub name: String,
    pub pubkey_b64: String,
    pub endpoints_json: String,
    pub last_sync_at: Option<i64>,
    pub last_cursor_ts: Option<i64>,
}

/// Delta payload exchanged between peers for LWW sync.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncChanges {
    pub clips: Vec<StoredClip>,
    pub collections: Vec<StoredCollection>,
    pub collection_items: Vec<StoredCollectionItem>,
}

/// Summary of how many remote records won LWW conflict resolution.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ApplyStats {
    pub clips_applied: usize,
    pub collections_applied: usize,
    pub collection_items_applied: usize,
}

/// SQLite-backed clipboard history store (`history.db`).
pub struct HistoryStore {
    conn: Connection,
    delete_stack: Vec<String>,
}

impl HistoryStore {
    /// Opens or creates `history.db` at `path` in WAL mode with foreign keys enabled.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    /// Opens an in-memory `HistoryStore` (useful for tests and benchmarks).
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;

        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS clips (
                id TEXT PRIMARY KEY,
                type TEXT NOT NULL,
                title TEXT,
                content TEXT,
                blob_path TEXT,
                raw_blob_path TEXT,
                raw_mime TEXT,
                thumb_path TEXT,
                width INTEGER,
                height INTEGER,
                byte_size INTEGER,
                preview TEXT,
                source_app TEXT,
                hash TEXT UNIQUE NOT NULL,
                pinned INTEGER DEFAULT 0,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                device_id TEXT NOT NULL,
                deleted_at INTEGER NULL,
                link_title TEXT,
                link_description TEXT,
                favicon_path TEXT
            );

            CREATE INDEX IF NOT EXISTS idx_clips_created_at
                ON clips(created_at DESC) WHERE deleted_at IS NULL;
            CREATE INDEX IF NOT EXISTS idx_clips_updated_at
                ON clips(updated_at);
            CREATE INDEX IF NOT EXISTS idx_clips_type
                ON clips(type) WHERE deleted_at IS NULL;
            CREATE INDEX IF NOT EXISTS idx_clips_pinned
                ON clips(pinned) WHERE deleted_at IS NULL;

            CREATE VIRTUAL TABLE IF NOT EXISTS clips_fts USING fts5(
                content,
                title,
                source_app,
                content='clips',
                content_rowid='rowid',
                tokenize='unicode61 remove_diacritics 2'
            );

            CREATE TRIGGER IF NOT EXISTS clips_ai AFTER INSERT ON clips
            WHEN new.deleted_at IS NULL
            BEGIN
                INSERT INTO clips_fts(rowid, content, title, source_app)
                VALUES (new.rowid, new.content, new.title, new.source_app);
            END;

            CREATE TRIGGER IF NOT EXISTS clips_ad AFTER DELETE ON clips
            WHEN old.deleted_at IS NULL
            BEGIN
                INSERT INTO clips_fts(clips_fts, rowid, content, title, source_app)
                VALUES ('delete', old.rowid, old.content, old.title, old.source_app);
            END;

            CREATE TRIGGER IF NOT EXISTS clips_au_soft_delete AFTER UPDATE ON clips
            WHEN old.deleted_at IS NULL AND new.deleted_at IS NOT NULL
            BEGIN
                INSERT INTO clips_fts(clips_fts, rowid, content, title, source_app)
                VALUES ('delete', old.rowid, old.content, old.title, old.source_app);
            END;

            CREATE TRIGGER IF NOT EXISTS clips_au_revive AFTER UPDATE ON clips
            WHEN old.deleted_at IS NOT NULL AND new.deleted_at IS NULL
            BEGIN
                INSERT INTO clips_fts(rowid, content, title, source_app)
                VALUES (new.rowid, new.content, new.title, new.source_app);
            END;

            CREATE TRIGGER IF NOT EXISTS clips_au_live AFTER UPDATE ON clips
            WHEN old.deleted_at IS NULL AND new.deleted_at IS NULL
            BEGIN
                INSERT INTO clips_fts(clips_fts, rowid, content, title, source_app)
                VALUES ('delete', old.rowid, old.content, old.title, old.source_app);
                INSERT INTO clips_fts(rowid, content, title, source_app)
                VALUES (new.rowid, new.content, new.title, new.source_app);
            END;

            CREATE TABLE IF NOT EXISTS collections (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                icon TEXT,
                color TEXT,
                sort INTEGER DEFAULT 0,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                device_id TEXT NOT NULL,
                deleted_at INTEGER NULL
            );

            CREATE TABLE IF NOT EXISTS collection_items (
                collection_id TEXT NOT NULL,
                clip_id TEXT NOT NULL,
                sort INTEGER DEFAULT 0,
                added_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                device_id TEXT NOT NULL,
                deleted_at INTEGER NULL,
                PRIMARY KEY (collection_id, clip_id),
                FOREIGN KEY (collection_id) REFERENCES collections(id) ON DELETE CASCADE,
                FOREIGN KEY (clip_id) REFERENCES clips(id) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_collection_items_clip
                ON collection_items(clip_id) WHERE deleted_at IS NULL;

            CREATE TABLE IF NOT EXISTS sync_peers (
                device_id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                pubkey_b64 TEXT NOT NULL,
                endpoints_json TEXT NOT NULL,
                last_sync_at INTEGER,
                last_cursor_ts INTEGER
            );

            CREATE TABLE IF NOT EXISTS settings_kv (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            ",
        )?;

        // Idempotent v0.4 schema migrations for existing history.db instances.
        migrate_add_column(&conn, "clips", "link_title", "TEXT")?;
        migrate_add_column(&conn, "clips", "link_description", "TEXT")?;
        migrate_add_column(&conn, "clips", "favicon_path", "TEXT")?;

        Ok(Self {
            conn,
            delete_stack: Vec::new(),
        })
    }

    // -------------------------------------------------------------------------
    // Clips CRUD & Tombstone-Reviving Re-Copy Upsert
    // -------------------------------------------------------------------------

    /// Inserts a clip or revives/bumps an existing clip with the same `hash`.
    ///
    /// If `hash` already exists (whether active or soft-deleted):
    /// - Revives `deleted_at = NULL`
    /// - Bumps `created_at`, `updated_at`, and `device_id`
    /// - Preserves existing `id`, `pinned`, `title`, and `collection_items`
    ///
    /// Returns the canonical clip `id` stored in the database.
    pub fn upsert_clip(&mut self, record: &StoredClip) -> Result<String> {
        let clip = &record.clip;
        let existing_id: Option<String> = self
            .conn
            .query_row(
                "SELECT id FROM clips WHERE hash = ?1",
                params![clip.content_hash],
                |row| row.get(0),
            )
            .optional()?;

        if let Some(id) = existing_id {
            self.conn.execute(
                "UPDATE clips SET
                    deleted_at = NULL,
                    created_at = MAX(created_at, ?2),
                    updated_at = MAX(updated_at, ?3),
                    device_id = ?4,
                    source_app = COALESCE(?5, source_app),
                    blob_path = COALESCE(?6, blob_path),
                    raw_blob_path = COALESCE(?7, raw_blob_path),
                    raw_mime = COALESCE(?8, raw_mime),
                    thumb_path = COALESCE(?9, thumb_path),
                    link_title = COALESCE(?10, link_title),
                    link_description = COALESCE(?11, link_description),
                    favicon_path = COALESCE(?12, favicon_path)
                 WHERE id = ?1",
                params![
                    id,
                    clip.created_at_ms,
                    clip.updated_at_ms,
                    record.device_id,
                    clip.source_app,
                    record.blob_path,
                    record.raw_blob_path,
                    record.raw_mime,
                    record.thumb_path,
                    record.link_title,
                    record.link_description,
                    record.favicon_path,
                ],
            )?;
            // Remove from undo stack if it was previously soft-deleted
            self.delete_stack.retain(|x| x != &id);
            return Ok(id);
        }

        self.conn.execute(
            "INSERT INTO clips (
                id, type, title, content, blob_path, raw_blob_path, raw_mime, thumb_path,
                width, height, byte_size, preview, source_app, hash, pinned,
                created_at, updated_at, device_id, deleted_at,
                link_title, link_description, favicon_path
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                ?16, ?17, ?18, ?19,
                ?20, ?21, ?22
            )",
            params![
                clip.id,
                clip.kind.as_str(),
                record.title,
                clip.text_content,
                record.blob_path,
                record.raw_blob_path,
                record.raw_mime,
                record.thumb_path,
                clip.image_width.map(i64::from),
                clip.image_height.map(i64::from),
                clip.byte_size as i64,
                clip.preview,
                clip.source_app,
                clip.content_hash,
                i64::from(clip.pinned),
                clip.created_at_ms,
                clip.updated_at_ms,
                record.device_id,
                record.deleted_at,
                record.link_title,
                record.link_description,
                record.favicon_path,
            ],
        )?;

        Ok(clip.id.clone())
    }

    /// Bulk-inserts clips inside a single transaction (useful for imports and benchmarks).
    pub fn insert_clips_batch(&mut self, records: &[StoredClip]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO clips (
                    id, type, title, content, blob_path, raw_blob_path, raw_mime, thumb_path,
                    width, height, byte_size, preview, source_app, hash, pinned,
                    created_at, updated_at, device_id, deleted_at,
                    link_title, link_description, favicon_path
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                    ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                    ?16, ?17, ?18, ?19,
                    ?20, ?21, ?22
                )",
            )?;
            for record in records {
                let clip = &record.clip;
                stmt.execute(params![
                    clip.id,
                    clip.kind.as_str(),
                    record.title,
                    clip.text_content,
                    record.blob_path,
                    record.raw_blob_path,
                    record.raw_mime,
                    record.thumb_path,
                    clip.image_width.map(i64::from),
                    clip.image_height.map(i64::from),
                    clip.byte_size as i64,
                    clip.preview,
                    clip.source_app,
                    clip.content_hash,
                    i64::from(clip.pinned),
                    clip.created_at_ms,
                    clip.updated_at_ms,
                    record.device_id,
                    record.deleted_at,
                    record.link_title,
                    record.link_description,
                    record.favicon_path,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Fetches a clip by ID (active only unless `include_deleted` is true).
    pub fn get_clip(&self, id: &str, include_deleted: bool) -> Result<Option<StoredClip>> {
        let sql = if include_deleted {
            "SELECT id, type, title, content, blob_path, raw_blob_path, raw_mime, thumb_path,
                    width, height, byte_size, preview, source_app, hash, pinned,
                    created_at, updated_at, device_id, deleted_at,
                    link_title, link_description, favicon_path
             FROM clips WHERE id = ?1"
        } else {
            "SELECT id, type, title, content, blob_path, raw_blob_path, raw_mime, thumb_path,
                    width, height, byte_size, preview, source_app, hash, pinned,
                    created_at, updated_at, device_id, deleted_at,
                    link_title, link_description, favicon_path
             FROM clips WHERE id = ?1 AND deleted_at IS NULL"
        };
        let clip = self
            .conn
            .query_row(sql, params![id], row_to_stored_clip)
            .optional()?;
        Ok(clip)
    }

    /// Updates a clip's `pinned` flag.
    pub fn set_clip_pinned(
        &self,
        id: &str,
        pinned: bool,
        updated_at: i64,
        device_id: &str,
    ) -> Result<bool> {
        let affected = self.conn.execute(
            "UPDATE clips SET pinned = ?2, updated_at = ?3, device_id = ?4
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id, i64::from(pinned), updated_at, device_id],
        )?;
        Ok(affected > 0)
    }

    /// Updates a clip's user-defined `title`.
    pub fn set_clip_title(
        &self,
        id: &str,
        title: Option<&str>,
        updated_at: i64,
        device_id: &str,
    ) -> Result<bool> {
        let affected = self.conn.execute(
            "UPDATE clips SET title = ?2, updated_at = ?3, device_id = ?4
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id, title, updated_at, device_id],
        )?;
        Ok(affected > 0)
    }

    /// Enriches an active clip with fetched link preview metadata (`link_title`,
    /// `link_description`, optional `thumb_path`, and `favicon_path`).
    pub fn update_clip_link_metadata(
        &self,
        id: &str,
        link_title: Option<&str>,
        link_description: Option<&str>,
        thumb_path: Option<&str>,
        favicon_path: Option<&str>,
    ) -> Result<bool> {
        let affected = self.conn.execute(
            "UPDATE clips SET
                link_title = COALESCE(?2, link_title),
                link_description = COALESCE(?3, link_description),
                thumb_path = COALESCE(?4, thumb_path),
                favicon_path = COALESCE(?5, favicon_path)
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id, link_title, link_description, thumb_path, favicon_path],
        )?;
        Ok(affected > 0)
    }

    /// Updates a text/code/link clip's content inline (`⌘E`), refreshing `content`,
    /// `preview`, `hash`, `byte_size`, `updated_at`, and `device_id` (triggering FTS5 update).
    pub fn update_clip_content(
        &mut self,
        id: &str,
        new_text: &str,
        new_preview: &str,
        new_hash: &str,
        now_ms: i64,
        device_id: &str,
    ) -> Result<bool> {
        let tx = self.conn.transaction()?;
        // Remove any soft-deleted tombstone carrying the same hash to avoid UNIQUE(hash) conflict.
        tx.execute(
            "DELETE FROM clips WHERE hash = ?1 AND id != ?2 AND deleted_at IS NOT NULL",
            params![new_hash, id],
        )?;
        let affected = tx.execute(
            "UPDATE clips SET
                content = ?2,
                preview = ?3,
                hash = ?4,
                byte_size = ?5,
                updated_at = ?6,
                device_id = ?7
             WHERE id = ?1 AND deleted_at IS NULL",
            params![
                id,
                new_text,
                new_preview,
                new_hash,
                new_text.len() as i64,
                now_ms,
                device_id,
            ],
        )?;
        tx.commit()?;
        Ok(affected > 0)
    }

    /// Soft-deletes a clip (`deleted_at = deleted_at_ms`), removing it from FTS5 and
    /// pushing its ID onto the undo stack.
    pub fn delete_clip(&mut self, id: &str, deleted_at_ms: i64, device_id: &str) -> Result<bool> {
        let affected = self.conn.execute(
            "UPDATE clips SET deleted_at = ?2, updated_at = ?2, device_id = ?3
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id, deleted_at_ms, device_id],
        )?;
        if affected > 0 {
            self.delete_stack.push(id.to_string());
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Revives the most recently soft-deleted clip (`Cmd/Ctrl+Z`).
    ///
    /// Pops from the in-memory delete stack first; if empty, falls back to the
    /// most recently tombstoned clip in `clips`.
    pub fn undo_last_delete(&mut self, now_ms: i64, device_id: &str) -> Result<Option<StoredClip>> {
        let target_id = if let Some(id) = self.delete_stack.pop() {
            Some(id)
        } else {
            self.conn
                .query_row(
                    "SELECT id FROM clips WHERE deleted_at IS NOT NULL ORDER BY deleted_at DESC LIMIT 1",
                    [],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
        };

        let Some(id) = target_id else {
            return Ok(None);
        };

        self.conn.execute(
            "UPDATE clips SET deleted_at = NULL, updated_at = ?2, device_id = ?3 WHERE id = ?1",
            params![id, now_ms, device_id],
        )?;

        self.get_clip(&id, false)
    }

    /// Prunes the oldest unpinned clips that are not in any active `collection_items`,
    /// keeping at most `max_count` such clips.
    ///
    /// Returns the number of pruned clips.
    pub fn prune_unpinned(&self, max_count: usize) -> Result<usize> {
        let affected = self.conn.execute(
            "DELETE FROM clips
             WHERE id IN (
                 SELECT c.id FROM clips c
                 WHERE c.deleted_at IS NULL
                   AND c.pinned = 0
                   AND NOT EXISTS (
                       SELECT 1 FROM collection_items ci
                       WHERE ci.clip_id = c.id AND ci.deleted_at IS NULL
                   )
                 ORDER BY c.created_at DESC
                 LIMIT -1 OFFSET ?1
             )",
            params![max_count as i64],
        )?;
        Ok(affected)
    }

    // -------------------------------------------------------------------------
    // Hybrid Search (FTS5 + Fuzzy Rerank/Fallback)
    // -------------------------------------------------------------------------

    /// Searches active clips using SQLite FTS5 prefix/BM25 combined with
    /// `glaze_core::search::score_fuzzy` reranking and fallback.
    pub fn search_clips(
        &self,
        query: &str,
        filter: &ClipFilter,
        limit: usize,
    ) -> Result<Vec<StoredClip>> {
        let effective_limit = filter.limit.unwrap_or(limit).max(1);
        let trimmed = query.trim();

        if trimmed.is_empty() {
            return self.list_filtered_clips(filter, effective_limit);
        }

        let mut results: Vec<(f64, StoredClip)> = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();

        // 1. FTS5 prefix + BM25 pass
        if let Some(fts_query) = build_fts5_prefix_query(trimmed) {
            let mut sql = String::from(
                "SELECT c.id, c.type, c.title, c.content, c.blob_path, c.raw_blob_path, c.raw_mime,
                        c.thumb_path, c.width, c.height, c.byte_size, c.preview, c.source_app,
                        c.hash, c.pinned, c.created_at, c.updated_at, c.device_id, c.deleted_at,
                        c.link_title, c.link_description, c.favicon_path,
                        bm25(clips_fts) AS rank
                 FROM clips_fts
                 JOIN clips c ON c.rowid = clips_fts.rowid
                 WHERE clips_fts MATCH ?1 AND c.deleted_at IS NULL",
            );
            let mut bind_vals: Vec<Value> = vec![Value::Text(fts_query)];
            append_filter_clauses(&mut sql, &mut bind_vals, filter);
            sql.push_str(" ORDER BY rank ASC, c.pinned DESC, c.created_at DESC LIMIT ?");
            let fts_cap = effective_limit.max(64) as i64;
            bind_vals.push(Value::Integer(fts_cap));

            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(bind_vals.iter()), |row| {
                let clip = row_to_stored_clip(row)?;
                let bm25_rank: f64 = row.get(22)?;
                Ok((bm25_rank, clip))
            })?;

            for row in rows {
                let (bm25_rank, stored) = row?;
                seen_ids.insert(stored.clip.id.clone());
                let fuzzy_boost = best_fuzzy_score(trimmed, &stored).unwrap_or(0) as f64;
                // Lower BM25 is better (more negative in SQLite FTS5); negate so higher is better.
                let combined =
                    (-bm25_rank) * 10.0 + fuzzy_boost + if stored.clip.pinned { 5.0 } else { 0.0 };
                results.push((combined, stored));
            }
        }

        // 2. Fuzzy subsequence fallback when FTS5 returned no matches (e.g. "gc" -> "GlazeClip")
        if results.is_empty() {
            let mut sql = String::from(
                "SELECT c.id, c.type, c.title, c.content, c.blob_path, c.raw_blob_path, c.raw_mime,
                        c.thumb_path, c.width, c.height, c.byte_size, c.preview, c.source_app,
                        c.hash, c.pinned, c.created_at, c.updated_at, c.device_id, c.deleted_at,
                        c.link_title, c.link_description, c.favicon_path
                 FROM clips c
                 WHERE c.deleted_at IS NULL",
            );
            let mut bind_vals: Vec<Value> = Vec::new();
            append_filter_clauses(&mut sql, &mut bind_vals, filter);
            sql.push_str(" ORDER BY c.pinned DESC, c.created_at DESC LIMIT 500");

            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(
                rusqlite::params_from_iter(bind_vals.iter()),
                row_to_stored_clip,
            )?;

            for row in rows {
                let stored = row?;
                if seen_ids.contains(&stored.clip.id) {
                    continue;
                }
                if let Some(score) = best_fuzzy_score(trimmed, &stored) {
                    let combined = f64::from(score) + if stored.clip.pinned { 5.0 } else { 0.0 };
                    results.push((combined, stored));
                }
            }
        }

        results.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.1.clip.created_at_ms.cmp(&a.1.clip.created_at_ms))
        });

        let offset = filter.offset.unwrap_or(0);
        Ok(results
            .into_iter()
            .skip(offset)
            .take(effective_limit)
            .map(|(_, c)| c)
            .collect())
    }

    fn list_filtered_clips(&self, filter: &ClipFilter, limit: usize) -> Result<Vec<StoredClip>> {
        let mut sql = String::from(
            "SELECT c.id, c.type, c.title, c.content, c.blob_path, c.raw_blob_path, c.raw_mime,
                    c.thumb_path, c.width, c.height, c.byte_size, c.preview, c.source_app,
                    c.hash, c.pinned, c.created_at, c.updated_at, c.device_id, c.deleted_at,
                    c.link_title, c.link_description, c.favicon_path
             FROM clips c
             WHERE c.deleted_at IS NULL",
        );
        let mut bind_vals: Vec<Value> = Vec::new();
        append_filter_clauses(&mut sql, &mut bind_vals, filter);
        sql.push_str(" ORDER BY c.pinned DESC, c.created_at DESC LIMIT ? OFFSET ?");
        bind_vals.push(Value::Integer(limit as i64));
        bind_vals.push(Value::Integer(filter.offset.unwrap_or(0) as i64));

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(bind_vals.iter()),
            row_to_stored_clip,
        )?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    // -------------------------------------------------------------------------
    // Collections (Pinboards) — Many-to-Many
    // -------------------------------------------------------------------------

    /// Creates or updates a collection (pinboard).
    pub fn upsert_collection(&self, record: &StoredCollection) -> Result<()> {
        let col = &record.collection;
        self.conn.execute(
            "INSERT INTO collections (id, name, icon, color, sort, created_at, updated_at, device_id, deleted_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                icon = excluded.icon,
                color = excluded.color,
                sort = excluded.sort,
                updated_at = excluded.updated_at,
                device_id = excluded.device_id,
                deleted_at = excluded.deleted_at",
            params![
                col.id,
                col.name,
                col.icon,
                col.color_hex,
                col.sort_order,
                col.created_at_ms,
                col.updated_at_ms,
                record.device_id,
                record.deleted_at,
            ],
        )?;
        Ok(())
    }

    /// Lists all active collections ordered by `sort ASC, created_at ASC`.
    pub fn list_collections(&self) -> Result<Vec<StoredCollection>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, icon, color, sort, created_at, updated_at, device_id, deleted_at
             FROM collections
             WHERE deleted_at IS NULL
             ORDER BY sort ASC, created_at ASC",
        )?;
        let rows = stmt.query_map([], row_to_stored_collection)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Soft-deletes a collection.
    pub fn delete_collection(&self, id: &str, deleted_at_ms: i64, device_id: &str) -> Result<bool> {
        let affected = self.conn.execute(
            "UPDATE collections SET deleted_at = ?2, updated_at = ?2, device_id = ?3
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id, deleted_at_ms, device_id],
        )?;
        Ok(affected > 0)
    }

    /// Updates an active collection's name, color hex, icon, and sort order
    /// (for pinboard rename, color/icon picker, and reorder).
    #[allow(clippy::too_many_arguments)]
    pub fn update_collection(
        &self,
        id: &str,
        name: &str,
        color_hex: Option<&str>,
        icon: Option<&str>,
        sort_order: i32,
        now_ms: i64,
        device_id: &str,
    ) -> Result<bool> {
        let affected = self.conn.execute(
            "UPDATE collections SET
                name = ?2,
                color = ?3,
                icon = ?4,
                sort = ?5,
                updated_at = ?6,
                device_id = ?7
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id, name, color_hex, icon, sort_order, now_ms, device_id],
        )?;
        Ok(affected > 0)
    }

    /// Adds a clip to a collection (or revives an existing tombstoned membership).
    pub fn add_clip_to_collection(
        &self,
        collection_id: &str,
        clip_id: &str,
        sort: i32,
        now_ms: i64,
        device_id: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO collection_items (collection_id, clip_id, sort, added_at, updated_at, device_id, deleted_at)
             VALUES (?1, ?2, ?3, ?4, ?4, ?5, NULL)
             ON CONFLICT(collection_id, clip_id) DO UPDATE SET
                sort = excluded.sort,
                updated_at = excluded.updated_at,
                device_id = excluded.device_id,
                deleted_at = NULL",
            params![collection_id, clip_id, sort, now_ms, device_id],
        )?;
        Ok(())
    }

    /// Soft-removes a clip from a collection.
    pub fn remove_clip_from_collection(
        &self,
        collection_id: &str,
        clip_id: &str,
        now_ms: i64,
        device_id: &str,
    ) -> Result<bool> {
        let affected = self.conn.execute(
            "UPDATE collection_items SET deleted_at = ?3, updated_at = ?3, device_id = ?4
             WHERE collection_id = ?1 AND clip_id = ?2 AND deleted_at IS NULL",
            params![collection_id, clip_id, now_ms, device_id],
        )?;
        Ok(affected > 0)
    }

    /// Lists active clip IDs in a collection ordered by `sort ASC, added_at DESC`.
    pub fn list_collection_clip_ids(&self, collection_id: &str) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT ci.clip_id
             FROM collection_items ci
             JOIN clips c ON c.id = ci.clip_id
             WHERE ci.collection_id = ?1
               AND ci.deleted_at IS NULL
               AND c.deleted_at IS NULL
             ORDER BY ci.sort ASC, ci.added_at DESC",
        )?;
        let rows = stmt.query_map(params![collection_id], |r| r.get(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    // -------------------------------------------------------------------------
    // LWW Delta Sync
    // -------------------------------------------------------------------------

    /// Exports all clips, collections, and collection_items with `updated_at > since_ts`
    /// (including tombstones so deletions propagate).
    pub fn export_changes_since(&self, since_ts: i64) -> Result<SyncChanges> {
        let mut clips_stmt = self.conn.prepare(
            "SELECT id, type, title, content, blob_path, raw_blob_path, raw_mime, thumb_path,
                    width, height, byte_size, preview, source_app, hash, pinned,
                    created_at, updated_at, device_id, deleted_at,
                    link_title, link_description, favicon_path
             FROM clips
             WHERE updated_at > ?1
             ORDER BY updated_at ASC",
        )?;
        let clips = clips_stmt
            .query_map(params![since_ts], row_to_stored_clip)?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut cols_stmt = self.conn.prepare(
            "SELECT id, name, icon, color, sort, created_at, updated_at, device_id, deleted_at
             FROM collections
             WHERE updated_at > ?1
             ORDER BY updated_at ASC",
        )?;
        let collections = cols_stmt
            .query_map(params![since_ts], row_to_stored_collection)?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut items_stmt = self.conn.prepare(
            "SELECT collection_id, clip_id, sort, added_at, updated_at, device_id, deleted_at
             FROM collection_items
             WHERE updated_at > ?1
             ORDER BY updated_at ASC",
        )?;
        let collection_items = items_stmt
            .query_map(params![since_ts], row_to_stored_collection_item)?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        Ok(SyncChanges {
            clips,
            collections,
            collection_items,
        })
    }

    /// Applies remote changes using deterministic Last-Write-Wins on `(updated_at, device_id)`
    /// plus tombstone propagation.
    pub fn apply_remote_changes(&mut self, changes: &SyncChanges) -> Result<ApplyStats> {
        let tx = self.conn.transaction()?;
        let mut stats = ApplyStats::default();

        // 1. Clips
        for remote in &changes.clips {
            let clip = &remote.clip;
            let local: Option<(String, i64, String)> = tx
                .query_row(
                    "SELECT id, updated_at, device_id FROM clips WHERE id = ?1 OR hash = ?2 LIMIT 1",
                    params![clip.id, clip.content_hash],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;

            match local {
                Some((local_id, local_ts, local_dev)) => {
                    if lww_wins(clip.updated_at_ms, &remote.device_id, local_ts, &local_dev) {
                        tx.execute(
                            "UPDATE clips SET
                                type = ?2,
                                title = ?3,
                                content = ?4,
                                blob_path = ?5,
                                raw_blob_path = ?6,
                                raw_mime = ?7,
                                thumb_path = ?8,
                                width = ?9,
                                height = ?10,
                                byte_size = ?11,
                                preview = ?12,
                                source_app = ?13,
                                pinned = ?14,
                                created_at = ?15,
                                updated_at = ?16,
                                device_id = ?17,
                                deleted_at = ?18,
                                link_title = ?19,
                                link_description = ?20,
                                favicon_path = ?21
                             WHERE id = ?1",
                            params![
                                local_id,
                                clip.kind.as_str(),
                                remote.title,
                                clip.text_content,
                                remote.blob_path,
                                remote.raw_blob_path,
                                remote.raw_mime,
                                remote.thumb_path,
                                clip.image_width.map(i64::from),
                                clip.image_height.map(i64::from),
                                clip.byte_size as i64,
                                clip.preview,
                                clip.source_app,
                                i64::from(clip.pinned),
                                clip.created_at_ms,
                                clip.updated_at_ms,
                                remote.device_id,
                                remote.deleted_at,
                                remote.link_title,
                                remote.link_description,
                                remote.favicon_path,
                            ],
                        )?;
                        stats.clips_applied += 1;
                    }
                }
                None => {
                    tx.execute(
                        "INSERT INTO clips (
                            id, type, title, content, blob_path, raw_blob_path, raw_mime, thumb_path,
                            width, height, byte_size, preview, source_app, hash, pinned,
                            created_at, updated_at, device_id, deleted_at,
                            link_title, link_description, favicon_path
                        ) VALUES (
                            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                            ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                            ?16, ?17, ?18, ?19,
                            ?20, ?21, ?22
                        )",
                        params![
                            clip.id,
                            clip.kind.as_str(),
                            remote.title,
                            clip.text_content,
                            remote.blob_path,
                            remote.raw_blob_path,
                            remote.raw_mime,
                            remote.thumb_path,
                            clip.image_width.map(i64::from),
                            clip.image_height.map(i64::from),
                            clip.byte_size as i64,
                            clip.preview,
                            clip.source_app,
                            clip.content_hash,
                            i64::from(clip.pinned),
                            clip.created_at_ms,
                            clip.updated_at_ms,
                            remote.device_id,
                            remote.deleted_at,
                            remote.link_title,
                            remote.link_description,
                            remote.favicon_path,
                        ],
                    )?;
                    stats.clips_applied += 1;
                }
            }
        }

        // 2. Collections
        for remote in &changes.collections {
            let col = &remote.collection;
            let local: Option<(i64, String)> = tx
                .query_row(
                    "SELECT updated_at, device_id FROM collections WHERE id = ?1",
                    params![col.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;

            let should_apply = match local {
                Some((local_ts, local_dev)) => {
                    lww_wins(col.updated_at_ms, &remote.device_id, local_ts, &local_dev)
                }
                None => true,
            };

            if should_apply {
                tx.execute(
                    "INSERT INTO collections (id, name, icon, color, sort, created_at, updated_at, device_id, deleted_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                     ON CONFLICT(id) DO UPDATE SET
                        name = excluded.name,
                        icon = excluded.icon,
                        color = excluded.color,
                        sort = excluded.sort,
                        updated_at = excluded.updated_at,
                        device_id = excluded.device_id,
                        deleted_at = excluded.deleted_at",
                    params![
                        col.id,
                        col.name,
                        col.icon,
                        col.color_hex,
                        col.sort_order,
                        col.created_at_ms,
                        col.updated_at_ms,
                        remote.device_id,
                        remote.deleted_at,
                    ],
                )?;
                stats.collections_applied += 1;
            }
        }

        // 3. Collection items (applied after clips & collections to satisfy FKs)
        for remote in &changes.collection_items {
            let item = &remote.item;
            let local: Option<(i64, String)> = tx
                .query_row(
                    "SELECT updated_at, device_id FROM collection_items
                     WHERE collection_id = ?1 AND clip_id = ?2",
                    params![item.collection_id, item.clip_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;

            let should_apply = match local {
                Some((local_ts, local_dev)) => {
                    lww_wins(remote.updated_at, &remote.device_id, local_ts, &local_dev)
                }
                None => true,
            };

            let fk_ok: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM collections WHERE id = ?1)
                        AND EXISTS(SELECT 1 FROM clips WHERE id = ?2)",
                    params![item.collection_id, item.clip_id],
                    |r| r.get(0),
                )
                .unwrap_or(false);

            if should_apply && fk_ok {
                tx.execute(
                    "INSERT INTO collection_items (collection_id, clip_id, sort, added_at, updated_at, device_id, deleted_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT(collection_id, clip_id) DO UPDATE SET
                        sort = excluded.sort,
                        updated_at = excluded.updated_at,
                        device_id = excluded.device_id,
                        deleted_at = excluded.deleted_at",
                    params![
                        item.collection_id,
                        item.clip_id,
                        item.sort_order,
                        item.added_at_ms,
                        remote.updated_at,
                        remote.device_id,
                        remote.deleted_at,
                    ],
                )?;
                stats.collection_items_applied += 1;
            }
        }

        tx.commit()?;
        Ok(stats)
    }

    // -------------------------------------------------------------------------
    // Sync Peers & Settings KV
    // -------------------------------------------------------------------------

    pub fn upsert_sync_peer(&self, peer: &SyncPeer) -> Result<()> {
        self.conn.execute(
            "INSERT INTO sync_peers (device_id, name, pubkey_b64, endpoints_json, last_sync_at, last_cursor_ts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(device_id) DO UPDATE SET
                name = excluded.name,
                pubkey_b64 = excluded.pubkey_b64,
                endpoints_json = excluded.endpoints_json,
                last_sync_at = excluded.last_sync_at,
                last_cursor_ts = excluded.last_cursor_ts",
            params![
                peer.device_id,
                peer.name,
                peer.pubkey_b64,
                peer.endpoints_json,
                peer.last_sync_at,
                peer.last_cursor_ts,
            ],
        )?;
        Ok(())
    }

    pub fn list_sync_peers(&self) -> Result<Vec<SyncPeer>> {
        let mut stmt = self.conn.prepare(
            "SELECT device_id, name, pubkey_b64, endpoints_json, last_sync_at, last_cursor_ts
             FROM sync_peers ORDER BY name ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(SyncPeer {
                device_id: r.get(0)?,
                name: r.get(1)?,
                pubkey_b64: r.get(2)?,
                endpoints_json: r.get(3)?,
                last_sync_at: r.get(4)?,
                last_cursor_ts: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings_kv (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        let val = self
            .conn
            .query_row(
                "SELECT value FROM settings_kv WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(val)
    }

    /// Returns the number of active (non-deleted) clips.
    pub fn count_active_clips(&self) -> Result<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM clips WHERE deleted_at IS NULL",
            [],
            |r| r.get(0),
        )?;
        Ok(count as usize)
    }
}

/// Idempotently adds a column to an existing table, ignoring SQLite's duplicate-column error.
fn migrate_add_column(conn: &Connection, table: &str, column: &str, col_type: &str) -> Result<()> {
    let sql = format!("ALTER TABLE {table} ADD COLUMN {column} {col_type}");
    match conn.execute(&sql, []) {
        Ok(_) => Ok(()),
        Err(rusqlite::Error::SqliteFailure(_, Some(ref msg)))
            if msg.to_ascii_lowercase().contains("duplicate column name") =>
        {
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

/// Deterministic Last-Write-Wins comparator: `(remote_ts, remote_dev) > (local_ts, local_dev)`.
fn lww_wins(remote_ts: i64, remote_dev: &str, local_ts: i64, local_dev: &str) -> bool {
    (remote_ts, remote_dev) > (local_ts, local_dev)
}

fn build_fts5_prefix_query(query: &str) -> Option<String> {
    let mut terms = Vec::new();
    for raw in query.split_whitespace() {
        let cleaned: String = raw
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if !cleaned.is_empty() {
            terms.push(format!("\"{cleaned}\"*"));
        }
    }
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" AND "))
    }
}

fn best_fuzzy_score(query: &str, stored: &StoredClip) -> Option<u32> {
    let mut best: Option<u32> = None;
    for candidate in [
        stored.title.as_deref(),
        stored.link_title.as_deref(),
        stored.link_description.as_deref(),
        stored.clip.text_content.as_deref(),
        Some(stored.clip.preview.as_str()),
        stored.clip.source_app.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(s) = score_fuzzy(query, candidate) {
            best = Some(best.map_or(s, |cur| cur.max(s)));
        }
    }
    best
}

fn append_filter_clauses(sql: &mut String, bind_vals: &mut Vec<Value>, filter: &ClipFilter) {
    if let Some(kind) = filter.kind {
        sql.push_str(" AND c.type = ?");
        bind_vals.push(Value::Text(kind.as_str().to_string()));
    }
    if let Some(ref col_id) = filter.collection_id {
        sql.push_str(
            " AND EXISTS (SELECT 1 FROM collection_items ci WHERE ci.clip_id = c.id AND ci.collection_id = ? AND ci.deleted_at IS NULL)",
        );
        bind_vals.push(Value::Text(col_id.clone()));
    }
    if let Some(ref app) = filter.source_app {
        sql.push_str(" AND c.source_app = ?");
        bind_vals.push(Value::Text(app.clone()));
    }
    if filter.pinned_only {
        sql.push_str(" AND c.pinned = 1");
    }
    if let Some(date) = filter.date {
        let now_ms = current_unix_ms();
        match date {
            DateFilter::Any => {}
            DateFilter::Today => {
                sql.push_str(" AND c.created_at >= ?");
                bind_vals.push(Value::Integer(now_ms - 86_400_000));
            }
            DateFilter::Last7Days => {
                sql.push_str(" AND c.created_at >= ?");
                bind_vals.push(Value::Integer(now_ms - 7 * 86_400_000));
            }
            DateFilter::Last30Days => {
                sql.push_str(" AND c.created_at >= ?");
                bind_vals.push(Value::Integer(now_ms - 30 * 86_400_000));
            }
            DateFilter::Custom { from_ms, to_ms } => {
                sql.push_str(" AND c.created_at >= ? AND c.created_at <= ?");
                bind_vals.push(Value::Integer(from_ms));
                bind_vals.push(Value::Integer(to_ms));
            }
        }
    }
}

fn current_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn row_to_stored_clip(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredClip> {
    let type_str: String = row.get(1)?;
    let kind = ClipKind::parse(&type_str).unwrap_or(ClipKind::Text);
    let width: Option<i64> = row.get(8)?;
    let height: Option<i64> = row.get(9)?;
    let byte_size: Option<i64> = row.get(10)?;
    let preview: Option<String> = row.get(11)?;
    let pinned: i64 = row.get(14)?;

    Ok(StoredClip {
        clip: Clip {
            id: row.get(0)?,
            content_hash: row.get(13)?,
            kind,
            text_content: row.get(3)?,
            preview: preview.unwrap_or_default(),
            source_app: row.get(12)?,
            source_bundle_id: None,
            language: None,
            domain: None,
            color_hex: None,
            color_rgba: None,
            image_width: width.and_then(|v| u32::try_from(v).ok()),
            image_height: height.and_then(|v| u32::try_from(v).ok()),
            file_paths: Vec::new(),
            byte_size: byte_size.unwrap_or(0).max(0) as u64,
            pinned: pinned != 0,
            created_at_ms: row.get(15)?,
            updated_at_ms: row.get(16)?,
        },
        title: row.get(2)?,
        blob_path: row.get(4)?,
        raw_blob_path: row.get(5)?,
        raw_mime: row.get(6)?,
        thumb_path: row.get(7)?,
        link_title: row.get(19)?,
        link_description: row.get(20)?,
        favicon_path: row.get(21)?,
        device_id: row.get(17)?,
        deleted_at: row.get(18)?,
    })
}

fn row_to_stored_collection(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredCollection> {
    Ok(StoredCollection {
        collection: Collection {
            id: row.get(0)?,
            name: row.get(1)?,
            icon: row.get(2)?,
            color_hex: row.get(3)?,
            sort_order: row.get(4)?,
            created_at_ms: row.get(5)?,
            updated_at_ms: row.get(6)?,
        },
        device_id: row.get(7)?,
        deleted_at: row.get(8)?,
    })
}

fn row_to_stored_collection_item(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<StoredCollectionItem> {
    Ok(StoredCollectionItem {
        item: CollectionItem {
            collection_id: row.get(0)?,
            clip_id: row.get(1)?,
            sort_order: row.get(2)?,
            added_at_ms: row.get(3)?,
        },
        updated_at: row.get(4)?,
        device_id: row.get(5)?,
        deleted_at: row.get(6)?,
    })
}

#[cfg(test)]
mod v04_tests {
    use super::*;
    use glaze_core::hash::sha256_hex;

    fn sample_clip(id: &str, kind: ClipKind, text: &str, ts: i64) -> StoredClip {
        StoredClip::from_clip(
            Clip {
                id: id.to_string(),
                content_hash: sha256_hex(text.as_bytes()),
                kind,
                text_content: Some(text.to_string()),
                preview: text.to_string(),
                source_app: Some("Safari".to_string()),
                source_bundle_id: None,
                language: None,
                domain: None,
                color_hex: None,
                color_rgba: None,
                image_width: None,
                image_height: None,
                file_paths: Vec::new(),
                byte_size: text.len() as u64,
                pinned: false,
                created_at_ms: ts,
                updated_at_ms: ts,
            },
            "dev-a",
        )
    }

    #[test]
    fn migrates_v03_database_and_persists_link_metadata() {
        let dir = std::env::temp_dir().join(format!(
            "glazeclip-v04-mig-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("history.db");

        // Create legacy v0.3 schema (including FTS5 & triggers) without link_title / link_description / favicon_path
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE clips (
                    id TEXT PRIMARY KEY,
                    type TEXT NOT NULL,
                    title TEXT,
                    content TEXT,
                    blob_path TEXT,
                    raw_blob_path TEXT,
                    raw_mime TEXT,
                    thumb_path TEXT,
                    width INTEGER,
                    height INTEGER,
                    byte_size INTEGER,
                    preview TEXT,
                    source_app TEXT,
                    hash TEXT UNIQUE NOT NULL,
                    pinned INTEGER DEFAULT 0,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL,
                    device_id TEXT NOT NULL,
                    deleted_at INTEGER NULL
                );
                CREATE VIRTUAL TABLE clips_fts USING fts5(
                    content,
                    title,
                    source_app,
                    content='clips',
                    content_rowid='rowid',
                    tokenize='unicode61 remove_diacritics 2'
                );
                CREATE TRIGGER clips_ai AFTER INSERT ON clips
                WHEN new.deleted_at IS NULL
                BEGIN
                    INSERT INTO clips_fts(rowid, content, title, source_app)
                    VALUES (new.rowid, new.content, new.title, new.source_app);
                END;
                INSERT INTO clips (
                    id, type, content, byte_size, preview, source_app, hash,
                    pinned, created_at, updated_at, device_id
                ) VALUES (
                    'legacy-1', 'link', 'https://rust-lang.org', 21, 'https://rust-lang.org',
                    'Safari', 'legacyhash', 0, 1000, 1000, 'dev-old'
                );",
            )
            .unwrap();
        }

        // Opening with v0.4 HistoryStore must migrate seamlessly & idempotently
        let store = HistoryStore::open(&db_path).unwrap();
        let fetched = store.get_clip("legacy-1", false).unwrap().unwrap();
        assert_eq!(fetched.link_title, None);
        assert_eq!(fetched.link_description, None);
        assert_eq!(fetched.favicon_path, None);

        assert!(store
            .update_clip_link_metadata(
                "legacy-1",
                Some("Rust Programming Language"),
                Some("Empowering everyone to build reliable software."),
                Some("thumbs/rust-og.webp"),
                Some("favicons/rust.png"),
            )
            .unwrap());

        let updated = store.get_clip("legacy-1", false).unwrap().unwrap();
        assert_eq!(
            updated.link_title.as_deref(),
            Some("Rust Programming Language")
        );
        assert_eq!(
            updated.link_description.as_deref(),
            Some("Empowering everyone to build reliable software.")
        );
        assert_eq!(updated.thumb_path.as_deref(), Some("thumbs/rust-og.webp"));
        assert_eq!(updated.favicon_path.as_deref(), Some("favicons/rust.png"));

        // Re-opening again is completely idempotent
        drop(store);
        let reopened = HistoryStore::open(&db_path).unwrap();
        let again = reopened.get_clip("legacy-1", false).unwrap().unwrap();
        assert_eq!(again.link_title, updated.link_title);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn link_metadata_roundtrips_through_upsert_batch_search_and_sync() {
        let mut store = HistoryStore::open_in_memory().unwrap();

        let mut c1 = sample_clip("l1", ClipKind::Link, "https://example.com/prism", 1000);
        c1.link_title = Some("Kinetic Prism".to_string());
        c1.link_description = Some("Fluid clipboard craft".to_string());
        c1.favicon_path = Some("fav/prism.png".to_string());
        store.upsert_clip(&c1).unwrap();

        let mut c2 = sample_clip("l2", ClipKind::Link, "https://docs.rs/glaze", 2000);
        c2.link_title = Some("Glaze Docs".to_string());
        c2.link_description = Some("API reference".to_string());
        c2.favicon_path = Some("fav/docs.png".to_string());
        store.insert_clips_batch(&[c2]).unwrap();

        let found = store
            .search_clips("prism", &ClipFilter::default(), 10)
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].link_title.as_deref(), Some("Kinetic Prism"));
        assert_eq!(
            found[0].link_description.as_deref(),
            Some("Fluid clipboard craft")
        );
        assert_eq!(found[0].favicon_path.as_deref(), Some("fav/prism.png"));

        // Fuzzy fallback search matches link_title even when URL doesn't contain it
        let fuzzy = store
            .search_clips("API reference", &ClipFilter::default(), 10)
            .unwrap();
        assert_eq!(fuzzy.len(), 1);
        assert_eq!(fuzzy[0].clip.id, "l2");

        // Sync export & apply preserves link metadata
        let changes = store.export_changes_since(0).unwrap();
        let mut peer = HistoryStore::open_in_memory().unwrap();
        peer.apply_remote_changes(&changes).unwrap();
        let synced = peer.get_clip("l1", false).unwrap().unwrap();
        assert_eq!(synced.link_title.as_deref(), Some("Kinetic Prism"));
        assert_eq!(synced.favicon_path.as_deref(), Some("fav/prism.png"));
    }

    #[test]
    fn update_clip_content_updates_fields_and_fts5_index() {
        let mut store = HistoryStore::open_in_memory().unwrap();
        let c = sample_clip("edit-1", ClipKind::Text, "original alpha token", 1000);
        store.upsert_clip(&c).unwrap();

        let new_text = "rewritten omega snippet";
        let new_hash = sha256_hex(new_text.as_bytes());
        let ok = store
            .update_clip_content(
                "edit-1",
                new_text,
                "rewritten omega",
                &new_hash,
                5000,
                "dev-b",
            )
            .unwrap();
        assert!(ok);

        let fetched = store.get_clip("edit-1", false).unwrap().unwrap();
        assert_eq!(fetched.clip.text_content.as_deref(), Some(new_text));
        assert_eq!(fetched.clip.preview, "rewritten omega");
        assert_eq!(fetched.clip.content_hash, new_hash);
        assert_eq!(fetched.clip.byte_size, new_text.len() as u64);
        assert_eq!(fetched.clip.updated_at_ms, 5000);
        assert_eq!(fetched.device_id, "dev-b");

        // FTS5 index reflects the edited text and drops the old text
        let by_new = store
            .search_clips("omega", &ClipFilter::default(), 10)
            .unwrap();
        assert_eq!(by_new.len(), 1);
        assert_eq!(by_new[0].clip.id, "edit-1");

        let by_old = store
            .search_clips("alpha", &ClipFilter::default(), 10)
            .unwrap();
        assert!(by_old.is_empty());

        // Non-existent ID returns false
        assert!(!store
            .update_clip_content("missing", "x", "x", "h", 6000, "dev-b")
            .unwrap());
    }

    #[test]
    fn update_collection_renames_recolors_and_reorders() {
        let store = HistoryStore::open_in_memory().unwrap();

        let make_col = |id: &str, name: &str, sort: i32| {
            StoredCollection::from_collection(
                Collection {
                    id: id.to_string(),
                    name: name.to_string(),
                    color_hex: Some("#3B82F6".to_string()),
                    icon: Some("pin".to_string()),
                    sort_order: sort,
                    created_at_ms: 1000,
                    updated_at_ms: 1000,
                },
                "dev-a",
            )
        };

        store
            .upsert_collection(&make_col("col-1", "Work", 0))
            .unwrap();
        store
            .upsert_collection(&make_col("col-2", "Design", 1))
            .unwrap();

        assert!(store
            .update_collection(
                "col-2",
                "Brand Kit",
                Some("#F97316"),
                Some("palette"),
                -1,
                3000,
                "dev-b",
            )
            .unwrap());

        let cols = store.list_collections().unwrap();
        assert_eq!(cols.len(), 2);
        assert_eq!(cols[0].collection.id, "col-2");
        assert_eq!(cols[0].collection.name, "Brand Kit");
        assert_eq!(cols[0].collection.color_hex.as_deref(), Some("#F97316"));
        assert_eq!(cols[0].collection.icon.as_deref(), Some("palette"));
        assert_eq!(cols[0].collection.sort_order, -1);
        assert_eq!(cols[0].collection.updated_at_ms, 3000);
        assert_eq!(cols[0].device_id, "dev-b");

        assert!(!store
            .update_collection("missing", "Nope", None, None, 0, 4000, "dev-b")
            .unwrap());
    }
}
