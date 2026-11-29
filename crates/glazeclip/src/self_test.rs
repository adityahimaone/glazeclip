//! Automated end-to-end `--self-test` verification harness for GlazeClip.

use std::collections::HashMap;
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use ed25519_dalek::{Signer, SigningKey};
use glaze_clipboard::{ClipboardPolicy, MockClipboardBackend};
use glaze_core::hash::sha256_hex;
use glaze_core::model::{Clip, ClipFilter, ClipKind, RawClipboardPayload};
use glaze_core::search::score_fuzzy;
use glaze_core::spring::ScrollPhysics;
use glaze_core::theme::{
    AccentPreset, ColorMode, CornerMask, GlazeTheme, PanelEdge, PanelFrameMode, ShelfDensity,
};
use glaze_core::transform::{apply_text_transform, TextTransform};
use glaze_crypto::{
    decrypt_vault_item, derive_master_key, encrypt_vault_item, generate_salt, Argon2Params,
    CryptoError, VaultItemKind, VaultItemMeta, VaultItemPayload, VaultSession,
};
use glaze_storage::{HistoryStore, StoredClip};
use glaze_sync::{
    connect_paired_client, connect_paired_server, handle_message, pair_as_client, pair_as_server,
    recv_message, send_message, DeviceIdentity, PairingOffer, SyncMessage, SyncStore,
};
use glaze_updater::{
    verify_manifest, DownloadAsset, PublicKeyRing, ReleasePayload, SignedEnvelope, UpdateError,
};
use zeroize::Zeroizing;

use crate::controller::{AppController, IngestOutcome, PasteOutcome};
use crate::settings::AppSettings;

/// Runs all 9 automated end-to-end checks in a temporary data directory.
pub fn run_self_test() -> Result<(), String> {
    let tmp_dir = std::env::temp_dir().join(format!("glazeclip_self_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // 1. Cold startup initialization timing (< 300 ms) + idle RSS (< 30 MB)
    let t_start = Instant::now();
    let mut ctrl = AppController::open(&tmp_dir)?;
    let startup_ms = t_start.elapsed().as_secs_f64() * 1000.0;
    if startup_ms >= 300.0 {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(format!(
            "cold startup took {startup_ms:.2} ms (budget < 300 ms)"
        ));
    }

    #[cfg(target_os = "macos")]
    let rss_mb = crate::mac::process_rss_bytes() as f64 / (1024.0 * 1024.0);
    #[cfg(not(target_os = "macos"))]
    let rss_mb = 0.0f64;
    if rss_mb >= 30.0 {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(format!(
            "idle process RSS {rss_mb:.2} MB exceeds 30 MB budget"
        ));
    }

    // 2. macOS Liquid Glass detection & panel layout creation (< 100 ms)
    #[cfg(target_os = "macos")]
    let (glass_surface, panel_ms, panel_size) = {
        let glass = crate::mac::detect_glass_surface();
        let (size, elapsed_ms) = crate::mac::create_panel_layout_smoke_test()?;
        if elapsed_ms >= 100.0 {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(format!(
                "panel creation took {elapsed_ms:.2} ms (budget < 100 ms)"
            ));
        }
        (glass, elapsed_ms, size)
    };
    #[cfg(not(target_os = "macos"))]
    let (glass_surface, panel_ms, panel_size) = ("non-macos", 0.0f64, (720.0f64, 480.0f64));

    // 3. Insert 10,000 clips into HistoryStore & benchmark FTS5 + fuzzy search (< 50 ms)
    let search_ms = {
        let mut bench_store =
            HistoryStore::open_in_memory().map_err(|e| format!("open_in_memory failed: {e}"))?;
        let mut batch = Vec::with_capacity(10_000);
        for i in 0..10_000usize {
            let text = if i == 7_777 {
                "glazeclip liquid glass frosted blur shader pipeline benchmark".to_string()
            } else {
                format!("clipboard history entry {i} sample alpha beta gamma delta")
            };
            let hash = sha256_hex(text.as_bytes());
            batch.push(StoredClip::from_clip(
                Clip {
                    id: format!("bench-{i:05}"),
                    content_hash: hash,
                    kind: ClipKind::Text,
                    text_content: Some(text.clone()),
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
                    created_at_ms: 1_700_000_000_000 + i as i64,
                    updated_at_ms: 1_700_000_000_000 + i as i64,
                },
                "self-test",
            ));
        }
        bench_store
            .insert_clips_batch(&batch)
            .map_err(|e| format!("insert_clips_batch failed: {e}"))?;

        let t_search = Instant::now();
        let hits = bench_store
            .search_clips("liquid glass shader", &ClipFilter::default(), 50)
            .map_err(|e| format!("search_clips failed: {e}"))?;
        let best_fuzzy = hits
            .iter()
            .filter_map(|c| score_fuzzy("lgs", &c.clip.preview))
            .max();
        let elapsed_ms = t_search.elapsed().as_secs_f64() * 1000.0;

        if hits.len() != 1 || hits[0].clip.id != "bench-07777" || best_fuzzy.is_none() {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("10k FTS5 + fuzzy search returned unexpected results".to_string());
        }
        if elapsed_ms >= 50.0 {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(format!(
                "10k FTS5 + fuzzy search took {elapsed_ms:.2} ms (budget < 50 ms)"
            ));
        }
        elapsed_ms
    };

    // 4. Secret Guard keeps API key in Zeroizing RAM only (0 rows in history.db)
    {
        let payload = RawClipboardPayload {
            plain_text: Some("sk-proj-99887766554433221100aabbccddeeffGGHH".to_string()),
            source_app: Some("Terminal".to_string()),
            ..RawClipboardPayload::default()
        };
        let outcome = ctrl.ingest_clipboard_payload(&payload, Instant::now())?;
        if !matches!(outcome, IngestOutcome::GuardedSecret(_)) {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("Secret Guard failed to intercept API key".to_string());
        }
        let rows = ctrl
            .history
            .count_active_clips()
            .map_err(|e| format!("count_active_clips failed: {e}"))?;
        if rows != 0 || ctrl.ephemeral_secret.is_none() {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(format!("Secret Guard leaked to history.db (rows={rows})"));
        }
    }

    // 5. Vault Argon2id + XChaCha20-Poly1305 encrypt/decrypt, wrong-password rejection, auto-lock zeroize
    {
        let salt = generate_salt().map_err(|e| format!("salt gen: {e}"))?;
        let right_key =
            derive_master_key(b"correct-vault-pass", &salt, Argon2Params::fast_for_tests())
                .map_err(|e| format!("derive right key: {e}"))?;
        let wrong_key =
            derive_master_key(b"wrong-vault-pass", &salt, Argon2Params::fast_for_tests())
                .map_err(|e| format!("derive wrong key: {e}"))?;

        let meta = VaultItemMeta {
            id: "v-self-test".to_string(),
            kind: VaultItemKind::ApiKey,
            created_at: 1_700_000_000,
        };
        let payload = VaultItemPayload::ApiKey {
            service: "openai".to_string(),
            key: Zeroizing::new("sk-live-secret".to_string()),
            environment: "prod".to_string(),
        };

        let record = encrypt_vault_item(&right_key, &meta, &payload)
            .map_err(|e| format!("vault encrypt: {e}"))?;
        let decrypted =
            decrypt_vault_item(&right_key, &record).map_err(|e| format!("vault decrypt: {e}"))?;
        if decrypted != payload {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("vault decrypt roundtrip mismatch".to_string());
        }
        if decrypt_vault_item(&wrong_key, &record) != Err(CryptoError::DecryptionFailed) {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("vault wrong password was not rejected".to_string());
        }

        let t0 = Instant::now();
        let mut session = VaultSession::new();
        session.unlock(right_key, t0);
        assert!(session.is_unlocked());
        let expired = session.check_idle(t0 + Duration::from_secs(181));
        if !expired || !session.is_locked() {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("vault auto-lock did not trigger after 180s".to_string());
        }
    }

    // 6. 2-peer localhost Noise TCP sync (< 500 ms)
    let sync_ms = {
        let mac_id =
            DeviceIdentity::generate("mac-self-test").map_err(|e| format!("mac identity: {e}"))?;
        let win_id =
            DeviceIdentity::generate("win-self-test").map_err(|e| format!("win identity: {e}"))?;
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("tcp bind: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("local_addr: {e}"))?;
        let mut offer =
            PairingOffer::create(&mac_id, vec![addr]).map_err(|e| format!("pairing offer: {e}"))?;
        let pin = offer.pin.clone();
        let mac_pk = mac_id.public_key_bytes();

        let server = thread::spawn(move || -> Result<(), String> {
            let (s1, _) = listener.accept().map_err(|e| e.to_string())?;
            let (peer, _pair_chan) =
                pair_as_server(s1, &mac_id, &mut offer).map_err(|e| e.to_string())?;
            let mut known = HashMap::new();
            known.insert(peer.device_id.clone(), peer);

            let mut store = SyncStore::new("mac-self-test");
            store.upsert_local_clip(Clip {
                id: "sync-1".to_string(),
                content_hash: sha256_hex(b"hello sync"),
                kind: ClipKind::Text,
                text_content: Some("hello sync".to_string()),
                preview: "hello sync".to_string(),
                source_app: Some("Notes".to_string()),
                source_bundle_id: None,
                language: None,
                domain: None,
                color_hex: None,
                color_rgba: None,
                image_width: None,
                image_height: None,
                file_paths: Vec::new(),
                byte_size: 10,
                pinned: false,
                created_at_ms: 1_000,
                updated_at_ms: 2_000,
            });

            let (s2, _) = listener.accept().map_err(|e| e.to_string())?;
            let (_p, mut chan) =
                connect_paired_server(s2, &mac_id, &known).map_err(|e| e.to_string())?;
            send_message(&mut chan, &SyncMessage::Delta(store.build_delta()))
                .map_err(|e| e.to_string())?;
            let _ack = recv_message(&mut chan).map_err(|e| e.to_string())?;
            Ok(())
        });

        let t_sync = Instant::now();
        let c1 = TcpStream::connect(addr).map_err(|e| e.to_string())?;
        let (mac_peer, _pair_chan) =
            pair_as_client(c1, &win_id, &pin, Some(mac_pk)).map_err(|e| e.to_string())?;

        let c2 = TcpStream::connect(addr).map_err(|e| e.to_string())?;
        let (_p, mut chan) =
            connect_paired_client(c2, &win_id, &mac_peer).map_err(|e| e.to_string())?;
        let mut win_store = SyncStore::new("win-self-test");
        let msg = recv_message(&mut chan).map_err(|e| e.to_string())?;
        handle_message(&mut chan, &mut win_store, msg).map_err(|e| e.to_string())?;
        let elapsed_ms = t_sync.elapsed().as_secs_f64() * 1000.0;

        server
            .join()
            .map_err(|_| "sync server thread panicked".to_string())??;

        if !win_store.clips.contains_key("sync-1") {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("sync delta did not arrive at peer".to_string());
        }
        if elapsed_ms >= 500.0 {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(format!(
                "localhost Noise TCP sync took {elapsed_ms:.2} ms (budget < 500 ms)"
            ));
        }
        elapsed_ms
    };

    // 7. Updater Ed25519 signature acceptance & tampered-signature rejection
    {
        let sk = SigningKey::from_bytes(&[9u8; 32]);
        let mut ring = PublicKeyRing::new();
        ring.insert("self-test-key".to_string(), sk.verifying_key());

        let payload = ReleasePayload {
            schema: 1,
            version: "0.2.0".to_string(),
            headline: "Self-test release".to_string(),
            notes_url: "https://glazeclip.app/releases/0.2.0".to_string(),
            mac: Some(DownloadAsset {
                url: "https://glazeclip.app/downloads/GlazeClip-0.2.0.dmg".to_string(),
                size: 42,
                sha256: sha256_hex(b"dmg"),
            }),
            windows: None,
        };
        let payload_json =
            serde_json::to_string(&payload).map_err(|e| format!("payload json: {e}"))?;
        let sig = sk.sign(payload_json.as_bytes());
        let env = SignedEnvelope {
            payload: payload_json,
            signature: BASE64_STD.encode(sig.to_bytes()),
            key: "self-test-key".to_string(),
        };
        let raw = serde_json::to_string(&env).map_err(|e| format!("env json: {e}"))?;
        verify_manifest(&raw, &ring, "0.1.0")
            .map_err(|e| format!("valid manifest rejected: {e}"))?;

        let mut bad_sig = sig.to_bytes();
        bad_sig[0] ^= 0xFF;
        let bad_env = SignedEnvelope {
            signature: BASE64_STD.encode(bad_sig),
            ..env
        };
        let bad_raw = serde_json::to_string(&bad_env).map_err(|e| format!("bad env json: {e}"))?;
        if !matches!(
            verify_manifest(&bad_raw, &ring, "0.1.0"),
            Err(UpdateError::InvalidSignature)
        ) {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("tampered updater signature was not rejected".to_string());
        }
    }

    // 8. v0.3 AppSettings persistence, all 5 GlazeThemes (including Pill), directional CornerMask
    //    across all 4 PanelEdges, TextTransform, copy/paste by index, and PNG thumbnail generation
    {
        if AppSettings::default().frame_mode != PanelFrameMode::FlushDocked {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("AppSettings::default().frame_mode must be FlushDocked".to_string());
        }

        ctrl.set_theme(GlazeTheme::TokyoDusk);
        ctrl.set_color_mode(ColorMode::Dark);
        ctrl.set_accent(AccentPreset::Violet);
        ctrl.set_panel_edge(PanelEdge::Right);
        ctrl.set_frame_mode(PanelFrameMode::FlushDocked);
        ctrl.set_density(ShelfDensity::Compact);
        assert!(ctrl.toggle_panel_pinned());

        let reloaded = AppSettings::load_from_store(&ctrl.history);
        if reloaded != ctrl.settings {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("AppSettings persistence roundtrip mismatch".to_string());
        }

        // Verify all 5 themes (including Pill) resolve valid palettes
        if GlazeTheme::all().len() != 5 {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("expected 5 GlazeTheme presets".to_string());
        }
        for &theme in GlazeTheme::all() {
            ctrl.set_theme(theme);
            let pal = ctrl.palette(true);
            if pal.text_primary == pal.panel_bg {
                let _ = std::fs::remove_dir_all(&tmp_dir);
                return Err(format!("invalid palette for theme {theme:?}"));
            }
        }

        // Verify GlazeTheme::Pill floating geometry & GlazeTheme::LiquidGlaze directional CornerMask across all 4 edges
        for &edge in PanelEdge::all() {
            ctrl.set_panel_edge(edge);

            ctrl.set_theme(GlazeTheme::Pill);
            let pill_pal = ctrl.palette(true);
            if pill_pal.dock_margin != 12.0
                || pill_pal.panel_radius != 18.0
                || pill_pal.corner_mask != CornerMask::all()
            {
                let _ = std::fs::remove_dir_all(&tmp_dir);
                return Err(format!(
                    "Pill palette geometry mismatch on edge {edge:?}: margin={} radius={} mask={:?}",
                    pill_pal.dock_margin, pill_pal.panel_radius, pill_pal.corner_mask
                ));
            }

            ctrl.set_theme(GlazeTheme::LiquidGlaze);
            let glass_pal = ctrl.palette(true);
            if glass_pal.dock_margin != 0.0
                || glass_pal.panel_radius != 16.0
                || glass_pal.corner_mask != edge.docked_corners()
            {
                let _ = std::fs::remove_dir_all(&tmp_dir);
                return Err(format!(
                    "Glass directional CornerMask mismatch on edge {edge:?}: margin={} radius={} mask={:?}",
                    glass_pal.dock_margin, glass_pal.panel_radius, glass_pal.corner_mask
                ));
            }
        }

        // Verify all 4 panel edges cycle cleanly
        if PanelEdge::all().len() != 4 {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("expected 4 PanelEdge values".to_string());
        }
        ctrl.set_panel_edge(PanelEdge::Bottom);
        let mut visited = Vec::with_capacity(4);
        for _ in 0..4 {
            visited.push(ctrl.cycle_panel_edge());
        }
        if visited
            != [
                PanelEdge::Left,
                PanelEdge::Top,
                PanelEdge::Right,
                PanelEdge::Bottom,
            ]
        {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(format!("unexpected PanelEdge cycle order: {visited:?}"));
        }

        // Verify TextTransform + copy_clip_by_index / paste_clip_by_index flow
        if apply_text_transform(
            "https://glazeclip.dev/?utm_source=test&id=42",
            TextTransform::StripTrackingUrl,
        ) != "https://glazeclip.dev/?id=42"
            || apply_text_transform("  glaze  ", TextTransform::TrimWhitespace) != "glaze"
            || apply_text_transform("glaze", TextTransform::Uppercase) != "GLAZE"
            || apply_text_transform("GLAZE", TextTransform::Lowercase) != "glaze"
        {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("TextTransform verification failed".to_string());
        }

        let mock_backend = MockClipboardBackend::new();
        let now = Instant::now();
        ctrl.ingest_clipboard_payload(
            &RawClipboardPayload {
                plain_text: Some("  older clip  ".to_string()),
                source_app: Some("Notes".to_string()),
                ..RawClipboardPayload::default()
            },
            now,
        )?;
        thread::sleep(Duration::from_millis(2));
        ctrl.ingest_clipboard_payload(
            &RawClipboardPayload {
                plain_text: Some("newest clip".to_string()),
                source_app: Some("Notes".to_string()),
                ..RawClipboardPayload::default()
            },
            now,
        )?;
        ctrl.panel_visible = true;
        let copy_res = ctrl.copy_clip_by_index(1, true, &mock_backend)?;
        if !matches!(
            copy_res,
            PasteOutcome::CopiedOnly {
                plain_text: true,
                ..
            }
        ) || mock_backend.paste_count() != 0
            || !ctrl.panel_visible
        {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("copy_clip_by_index verification failed".to_string());
        }
        let paste_res = ctrl.paste_clip_by_index(0, false, &mock_backend)?;
        if !matches!(
            paste_res,
            PasteOutcome::DirectPasted {
                plain_text: false,
                ..
            }
        ) || mock_backend.paste_count() != 1
        {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("paste_clip_by_index verification failed".to_string());
        }
        let transformed =
            ctrl.apply_transform_by_index(1, TextTransform::TrimWhitespace, &mock_backend)?;
        if transformed.as_deref() != Some("older clip") {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("apply_transform_by_index verification failed".to_string());
        }

        // Verify write_thumbnail_png generation via BlobManager
        let seed_hash = sha256_hex(b"self-test-thumb-seed");
        let rgba = vec![180u8; 64 * 64 * 4];
        let (seed_png_path, _, _) = ctrl
            .blobs
            .write_thumbnail_rgba(&seed_hash, &rgba, 64, 64)
            .map_err(|e| format!("write_thumbnail_rgba failed: {e}"))?;
        let png_bytes =
            std::fs::read(&seed_png_path).map_err(|e| format!("read seed png failed: {e}"))?;
        let png_hash = sha256_hex(&png_bytes);
        let (thumb_path, tw, th) = ctrl
            .blobs
            .write_thumbnail_png(&png_hash, &png_bytes)
            .map_err(|e| format!("write_thumbnail_png failed: {e}"))?;
        if !thumb_path.exists() || tw != 64 || th != 64 {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(format!(
                "write_thumbnail_png produced unexpected output: path={} dims={tw}x{th}",
                thumb_path.display()
            ));
        }
    }

    // 9. v0.4 Kinetic Prism: ScrollPhysics max-scroll clamp, Pinboard rename/reorder,
    //    edit_clip_text FTS5 update, and paste_queue sequential pop
    {
        // 9a. ScrollPhysics max-scroll clamp, rubber-band cap, and zero-CPU settle
        let mut sp = ScrollPhysics::new();
        sp.set_bounds(1500.0, 500.0);
        if sp.max_scroll != 1000.0 {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(format!(
                "ScrollPhysics max_scroll mismatch: {}",
                sp.max_scroll
            ));
        }
        sp.scroll_to(5000.0);
        if sp.target != 1000.0 {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(format!("ScrollPhysics upper clamp failed: {}", sp.target));
        }
        sp.scroll_to(-500.0);
        if sp.target != 0.0 {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(format!("ScrollPhysics lower clamp failed: {}", sp.target));
        }
        sp.scroll_to(1000.0);
        sp.step(0.016, true);
        for _ in 0..30 {
            sp.apply_wheel(80.0);
        }
        if sp.target <= 1000.0 || sp.target > 1000.0 + ScrollPhysics::MAX_OVERSCROLL {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(format!(
                "ScrollPhysics overscroll cap failed: {}",
                sp.target
            ));
        }
        sp.release_overscroll();
        if sp.target != 1000.0 {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("ScrollPhysics release_overscroll did not clamp to max_scroll".to_string());
        }
        let mut settled = false;
        for _ in 0..120 {
            if !sp.step(0.016, false) {
                settled = true;
                break;
            }
        }
        if !settled || sp.offset != 1000.0 || sp.velocity != 0.0 {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("ScrollPhysics failed to settle to 0% idle CPU".to_string());
        }

        // 9b. Pinboard rename & reorder
        let col_a = ctrl.create_collection("Board A", Some("#06B6D4"))?;
        let col_b = ctrl.create_collection("Board B", Some("#8B5CF6"))?;
        if !ctrl.rename_collection(&col_a, "Prism Board")? {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("rename_collection failed".to_string());
        }
        if !ctrl.reorder_collection(&col_b, -1)? {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("reorder_collection failed".to_string());
        }
        if ctrl.collections.len() < 2
            || ctrl.collections[0].collection.id != col_b
            || ctrl.collections[1].collection.id != col_a
            || ctrl.collections[1].collection.name != "Prism Board"
        {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("pinboard rename/reorder state mismatch".to_string());
        }

        // 9c. edit_clip_text FTS5 update (clear step 8's SelfRecordGuard before synthetic ingest)
        ctrl.policy = ClipboardPolicy::new();
        let now = Instant::now();
        let edit_id = match ctrl.ingest_clipboard_payload(
            &RawClipboardPayload {
                plain_text: Some("before_inline_edit_cobalt".to_string()),
                source_app: Some("Notes".to_string()),
                ..RawClipboardPayload::default()
            },
            now,
        )? {
            IngestOutcome::Stored(id) => id,
            other => {
                let _ = std::fs::remove_dir_all(&tmp_dir);
                return Err(format!("expected Stored for edit test, got {other:?}"));
            }
        };
        if !ctrl.edit_clip_text(&edit_id, "after_inline_edit_prism")? {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("edit_clip_text returned false".to_string());
        }
        let hits_new = ctrl
            .history
            .search_clips("after_inline_edit_prism", &ClipFilter::default(), 10)
            .map_err(|e| format!("search_clips after edit failed: {e}"))?;
        let hits_old = ctrl
            .history
            .search_clips("before_inline_edit_cobalt", &ClipFilter::default(), 10)
            .map_err(|e| format!("search_clips old token failed: {e}"))?;
        if hits_new.len() != 1 || hits_new[0].clip.id != edit_id || !hits_old.is_empty() {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("edit_clip_text FTS5 re-index verification failed".to_string());
        }

        // 9d. paste_queue sequential pop
        let q_id_first = ctrl.visible_clips[0].clip.id.clone();
        let q_id_second = ctrl.visible_clips[1].clip.id.clone();
        if ctrl.toggle_queue_clip_by_index(0) != Some(1)
            || ctrl.toggle_queue_clip_by_index(1) != Some(2)
            || ctrl.queue_position(&q_id_first) != Some(1)
            || ctrl.queue_position(&q_id_second) != Some(2)
        {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("paste_queue enqueue/position verification failed".to_string());
        }
        let q_backend = MockClipboardBackend::new();
        let pop1 = ctrl.paste_next_in_queue(false, &q_backend)?;
        let pop2 = ctrl.paste_next_in_queue(false, &q_backend)?;
        let pop3 = ctrl.paste_next_in_queue(false, &q_backend)?;
        let pop1_ok = matches!(
            pop1,
            Some(PasteOutcome::DirectPasted { ref clip_id, .. }) if clip_id == &q_id_first
        );
        let pop2_ok = matches!(
            pop2,
            Some(PasteOutcome::DirectPasted { ref clip_id, .. }) if clip_id == &q_id_second
        );
        if !pop1_ok || !pop2_ok || pop3.is_some() || q_backend.paste_count() != 2 {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("paste_queue sequential pop verification failed".to_string());
        }
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);

    println!(
        "SELF_TEST_OK startup_ms={startup_ms:.2} glass={glass_surface} panel_ms={panel_ms:.2} panel={}x{} search_10k_ms={search_ms:.2} secret_guard=ram_only vault=ok sync_ms={sync_ms:.2} updater_ed25519=ok settings_v4=ok pill_corners=ok pastepal_flow=ok thumb_png=ok v04_kinetic=ok rss_mb={rss_mb:.2}",
        panel_size.0 as u32,
        panel_size.1 as u32
    );
    Ok(())
}
