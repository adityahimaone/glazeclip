//! Isolated encrypted vault SQLite store (`vault.db`).
//!
//! `VaultStore` NEVER shares a connection or `ATTACH` with `history.db`,
//! and NEVER handles plaintext secrets or encryption keys — it only persists
//! opaque encrypted payloads, nonces, and KDF metadata.

use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::Result;

/// An encrypted record persisted in `vault.db`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultItemRecord {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub encrypted_payload: Vec<u8>,
    pub nonce: Vec<u8>,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_used_at: Option<i64>,
}

/// Separate SQLite database (`vault.db`) for encrypted vault items and KDF metadata.
pub struct VaultStore {
    conn: Connection,
}

impl VaultStore {
    /// Opens or creates `vault.db` at `path` in WAL mode with foreign keys enabled.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    /// Opens an in-memory `VaultStore` (useful for tests).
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
            CREATE TABLE IF NOT EXISTS vault_meta (
                key TEXT PRIMARY KEY,
                value BLOB NOT NULL
            );

            CREATE TABLE IF NOT EXISTS vault_items (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                label TEXT NOT NULL,
                encrypted_payload BLOB NOT NULL,
                nonce BLOB NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                last_used_at INTEGER
            );

            CREATE INDEX IF NOT EXISTS idx_vault_items_updated_at
                ON vault_items(updated_at DESC);
            ",
        )?;
        Ok(Self { conn })
    }

    /// Stores a metadata key/value blob (e.g., Argon2 salt, params, key_check canary).
    pub fn set_meta(&self, key: &str, value: &[u8]) -> Result<()> {
        self.conn.execute(
            "INSERT INTO vault_meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Loads a metadata blob by key.
    pub fn get_meta(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let val = self
            .conn
            .query_row(
                "SELECT value FROM vault_meta WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(val)
    }

    /// Deletes a metadata key.
    pub fn delete_meta(&self, key: &str) -> Result<bool> {
        let affected = self
            .conn
            .execute("DELETE FROM vault_meta WHERE key = ?1", params![key])?;
        Ok(affected > 0)
    }

    /// Inserts or updates an encrypted vault item.
    pub fn upsert_item(&self, item: &VaultItemRecord) -> Result<()> {
        self.conn.execute(
            "INSERT INTO vault_items
                (id, kind, label, encrypted_payload, nonce, created_at, updated_at, last_used_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                kind = excluded.kind,
                label = excluded.label,
                encrypted_payload = excluded.encrypted_payload,
                nonce = excluded.nonce,
                updated_at = excluded.updated_at,
                last_used_at = COALESCE(excluded.last_used_at, vault_items.last_used_at)",
            params![
                item.id,
                item.kind,
                item.label,
                item.encrypted_payload,
                item.nonce,
                item.created_at,
                item.updated_at,
                item.last_used_at,
            ],
        )?;
        Ok(())
    }

    /// Fetches an encrypted vault item by ID.
    pub fn get_item(&self, id: &str) -> Result<Option<VaultItemRecord>> {
        let item = self
            .conn
            .query_row(
                "SELECT id, kind, label, encrypted_payload, nonce, created_at, updated_at, last_used_at
                 FROM vault_items WHERE id = ?1",
                params![id],
                row_to_vault_item,
            )
            .optional()?;
        Ok(item)
    }

    /// Lists all encrypted vault items ordered by most recently updated.
    pub fn list_items(&self) -> Result<Vec<VaultItemRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, label, encrypted_payload, nonce, created_at, updated_at, last_used_at
             FROM vault_items
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], row_to_vault_item)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Updates `last_used_at` for a vault item.
    pub fn touch_item_used(&self, id: &str, used_at: i64) -> Result<bool> {
        let affected = self.conn.execute(
            "UPDATE vault_items SET last_used_at = ?2 WHERE id = ?1",
            params![id, used_at],
        )?;
        Ok(affected > 0)
    }

    /// Permanently deletes a vault item by ID.
    pub fn delete_item(&self, id: &str) -> Result<bool> {
        let affected = self
            .conn
            .execute("DELETE FROM vault_items WHERE id = ?1", params![id])?;
        Ok(affected > 0)
    }

    /// Returns the number of stored vault items.
    pub fn count_items(&self) -> Result<usize> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM vault_items", [], |r| r.get(0))?;
        Ok(count as usize)
    }
}

fn row_to_vault_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<VaultItemRecord> {
    Ok(VaultItemRecord {
        id: row.get(0)?,
        kind: row.get(1)?,
        label: row.get(2)?,
        encrypted_payload: row.get(3)?,
        nonce: row.get(4)?,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
        last_used_at: row.get(7)?,
    })
}
