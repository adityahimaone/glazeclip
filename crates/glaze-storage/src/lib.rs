//! GlazeClip local-first SQLite storage layer (`history.db` + isolated `vault.db` + external blobs).

pub mod blob;
pub mod error;
pub mod history;
pub mod vault;

pub use blob::{
    downsample_area_rgba, downsample_bilinear_rgba, fit_within, read_png_dimensions,
    thumbnail_is_low_res, BlobManager, LEGACY_THUMB_DIM, MAX_THUMB_DIM,
};
pub use error::{Result, StorageError};
pub use history::{
    ApplyStats, HistoryStore, StoredClip, StoredCollection, StoredCollectionItem, SyncChanges,
    SyncPeer, DEFAULT_MAX_UNPINNED,
};
pub use vault::{VaultItemRecord, VaultStore};

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use glaze_core::hash::sha256_hex;
    use glaze_core::model::{Clip, ClipFilter, ClipKind, Collection};

    use super::*;

    fn make_clip(id: &str, text: &str, ts: i64, device: &str) -> StoredClip {
        let hash = sha256_hex(text.as_bytes());
        let clip = Clip {
            id: id.to_string(),
            content_hash: hash,
            kind: ClipKind::Text,
            text_content: Some(text.to_string()),
            preview: text.chars().take(120).collect(),
            source_app: Some("Terminal".to_string()),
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
        };
        StoredClip::from_clip(clip, device)
    }

    fn make_collection(id: &str, name: &str, ts: i64, device: &str) -> StoredCollection {
        StoredCollection::from_collection(
            Collection {
                id: id.to_string(),
                name: name.to_string(),
                color_hex: Some("#0A84FF".to_string()),
                icon: Some("pin".to_string()),
                sort_order: 0,
                created_at_ms: ts,
                updated_at_ms: ts,
            },
            device,
        )
    }

    #[test]
    fn sha256_dedup_and_tombstone_reviving_upsert() {
        let mut store = HistoryStore::open_in_memory().unwrap();

        let mut c1 = make_clip("clip-1", "cargo build --release", 1000, "dev-a");
        c1.title = Some("Release Build".to_string());
        c1.clip.pinned = true;
        let id1 = store.upsert_clip(&c1).unwrap();
        assert_eq!(id1, "clip-1");

        // Add to a collection to verify membership survives soft-delete & revive
        let col = make_collection("col-1", "Dev Commands", 1000, "dev-a");
        store.upsert_collection(&col).unwrap();
        store
            .add_clip_to_collection("col-1", "clip-1", 0, 1050, "dev-a")
            .unwrap();

        // Soft-delete clip-1 -> must disappear from FTS5 search
        assert!(store.delete_clip("clip-1", 2000, "dev-a").unwrap());
        let hits = store
            .search_clips("cargo", &ClipFilter::default(), 10)
            .unwrap();
        assert!(hits.is_empty(), "soft-deleted clip must not appear in FTS5");

        // Re-copy same text with a different ID -> must revive clip-1, bump timestamps,
        // preserve pinned/title/collection_items, and re-index in FTS5.
        let c2 = make_clip("clip-2-new", "cargo build --release", 3000, "dev-b");
        let revived_id = store.upsert_clip(&c2).unwrap();
        assert_eq!(revived_id, "clip-1");

        let revived = store.get_clip("clip-1", false).unwrap().unwrap();
        assert_eq!(revived.deleted_at, None);
        assert!(revived.clip.pinned);
        assert_eq!(revived.title.as_deref(), Some("Release Build"));
        assert_eq!(revived.clip.created_at_ms, 3000);
        assert_eq!(revived.clip.updated_at_ms, 3000);
        assert_eq!(revived.device_id, "dev-b");
        assert_eq!(
            store.list_collection_clip_ids("col-1").unwrap(),
            vec!["clip-1".to_string()]
        );

        let hits_after = store
            .search_clips("cargo", &ClipFilter::default(), 10)
            .unwrap();
        assert_eq!(hits_after.len(), 1);
        assert_eq!(hits_after[0].clip.id, "clip-1");
    }

    #[test]
    fn pinboards_undo_delete_prune_and_lww_merge() {
        let mut dev_a = HistoryStore::open_in_memory().unwrap();
        let mut dev_b = HistoryStore::open_in_memory().unwrap();

        // Create two pinboards and 4 clips on dev_a
        dev_a
            .upsert_collection(&make_collection("col-work", "Work", 100, "dev-a"))
            .unwrap();
        dev_a
            .upsert_collection(&make_collection("col-snippets", "Snippets", 100, "dev-a"))
            .unwrap();

        for i in 1..=4 {
            let mut c = make_clip(
                &format!("c-{i}"),
                &format!("snippet number {i}"),
                1000 + i * 100,
                "dev-a",
            );
            if i == 1 {
                c.clip.pinned = true;
            }
            dev_a.upsert_clip(&c).unwrap();
        }

        // Many-to-many: c-2 belongs to BOTH pinboards
        dev_a
            .add_clip_to_collection("col-work", "c-2", 0, 1500, "dev-a")
            .unwrap();
        dev_a
            .add_clip_to_collection("col-snippets", "c-2", 0, 1500, "dev-a")
            .unwrap();

        // Soft-delete c-3 and undo it
        assert!(dev_a.delete_clip("c-3", 1600, "dev-a").unwrap());
        assert!(dev_a.get_clip("c-3", false).unwrap().is_none());
        let undone = dev_a.undo_last_delete(1700, "dev-a").unwrap().unwrap();
        assert_eq!(undone.clip.id, "c-3");
        assert!(dev_a.get_clip("c-3", false).unwrap().is_some());

        // Prune unpinned to max 1: c-1 (pinned) and c-2 (in collections) must survive;
        // between c-3 (ts 1300) and c-4 (ts 1400), c-3 is older and gets pruned.
        let pruned = dev_a.prune_unpinned(1).unwrap();
        assert_eq!(pruned, 1);
        assert!(dev_a.get_clip("c-1", false).unwrap().is_some());
        assert!(dev_a.get_clip("c-2", false).unwrap().is_some());
        assert!(dev_a.get_clip("c-3", false).unwrap().is_none());
        assert!(dev_a.get_clip("c-4", false).unwrap().is_some());

        // Export delta from dev_a and apply to dev_b
        let delta = dev_a.export_changes_since(0).unwrap();
        let stats = dev_b.apply_remote_changes(&delta).unwrap();
        assert_eq!(stats.clips_applied, 3);
        assert_eq!(stats.collections_applied, 2);
        assert_eq!(stats.collection_items_applied, 2);

        // LWW conflict: dev_b updates c-4 title at ts=5000, dev_a updates at ts=4000 -> dev_b wins
        dev_b
            .set_clip_title("c-4", Some("Newer on B"), 5000, "dev-b")
            .unwrap();
        dev_a
            .set_clip_title("c-4", Some("Older on A"), 4000, "dev-a")
            .unwrap();

        let delta_a = dev_a.export_changes_since(3000).unwrap();
        let stats_b = dev_b.apply_remote_changes(&delta_a).unwrap();
        assert_eq!(stats_b.clips_applied, 0);
        assert_eq!(
            dev_b
                .get_clip("c-4", false)
                .unwrap()
                .unwrap()
                .title
                .as_deref(),
            Some("Newer on B")
        );

        let delta_b = dev_b.export_changes_since(3000).unwrap();
        let stats_a = dev_a.apply_remote_changes(&delta_b).unwrap();
        assert_eq!(stats_a.clips_applied, 1);
        assert_eq!(
            dev_a
                .get_clip("c-4", false)
                .unwrap()
                .unwrap()
                .title
                .as_deref(),
            Some("Newer on B")
        );
    }

    #[test]
    fn vault_is_completely_isolated_from_history() {
        let dir =
            std::env::temp_dir().join(format!("glazeclip_vault_isolation_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let history_path = dir.join("history.db");
        let vault_path = dir.join("vault.db");

        let mut history = HistoryStore::open(&history_path).unwrap();
        let vault = VaultStore::open(&vault_path).unwrap();

        assert!(history_path.exists());
        assert!(vault_path.exists());
        assert_ne!(history_path, vault_path);

        history
            .upsert_clip(&make_clip("h-1", "public clipboard note", 1000, "dev-a"))
            .unwrap();

        vault.set_meta("argon2_salt", b"0123456789abcdef").unwrap();
        vault
            .upsert_item(&VaultItemRecord {
                id: "v-1".to_string(),
                kind: "api_key".to_string(),
                label: "SuperSecretVaultToken".to_string(),
                encrypted_payload: vec![0xDE, 0xAD, 0xBE, 0xEF],
                nonce: vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12],
                created_at: 1000,
                updated_at: 1000,
                last_used_at: None,
            })
            .unwrap();

        // History search must NEVER return vault records
        let hits = history
            .search_clips("SuperSecretVaultToken", &ClipFilter::default(), 20)
            .unwrap();
        assert!(hits.is_empty());
        assert_eq!(history.count_active_clips().unwrap(), 1);
        assert_eq!(vault.count_items().unwrap(), 1);
        assert_eq!(
            vault.get_meta("argon2_salt").unwrap().as_deref(),
            Some(b"0123456789abcdef".as_slice())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blob_and_thumbnail_downsampler() {
        let dir = std::env::temp_dir().join(format!("glazeclip_blobs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mgr = BlobManager::new(&dir).unwrap();

        let hash = sha256_hex(b"sample-blob");
        let blob_path = mgr.write_blob(&hash, b"sample-blob").unwrap();
        assert!(blob_path.exists());
        assert_eq!(mgr.read_blob(&hash).unwrap(), b"sample-blob");

        // 1280x960 RGBA -> should downsample to 640x480 Retina PNG
        let rgba = vec![128u8; 1280 * 960 * 4];
        let (thumb_path, tw, th) = mgr.write_thumbnail_rgba(&hash, &rgba, 1280, 960).unwrap();
        assert!(thumb_path.exists());
        assert_eq!((tw, th), (640, 480));
        assert!(!thumbnail_is_low_res(&thumb_path));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fts5_search_10k_clips_under_50ms() {
        let mut store = HistoryStore::open_in_memory().unwrap();

        let mut batch = Vec::with_capacity(10_000);
        for i in 0..10_000 {
            let text = if i == 7_777 {
                "glazeclip liquid glass frosted blur shader pipeline benchmark".to_string()
            } else {
                format!(
                    "clipboard history entry number {i} with sample words alpha beta gamma delta"
                )
            };
            batch.push(make_clip(
                &format!("clip-{i:05}"),
                &text,
                1_700_000_000_000 + i as i64,
                "bench-dev",
            ));
        }
        store.insert_clips_batch(&batch).unwrap();
        assert_eq!(store.count_active_clips().unwrap(), 10_000);

        let start = Instant::now();
        let hits = store
            .search_clips("liquid glass shader", &ClipFilter::default(), 50)
            .unwrap();
        let elapsed = start.elapsed();

        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].clip.id, "clip-07777");
        assert!(
            elapsed.as_millis() < 50,
            "10,000-clip FTS5 search took {:?}, expected < 50 ms",
            elapsed
        );
        eprintln!("10,000-clip FTS5 search latency: {:?}", elapsed);
    }
}
