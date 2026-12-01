//! Peer-to-peer LAN & Tailscale sync, Hybrid Desktop Pairing (ADR-009), and Noise-style TCP transport.

pub mod discovery;
pub mod error;
pub mod identity;
pub mod pairing;
pub mod protocol;
pub mod tailscale;
pub mod transport;

pub use discovery::{dial_endpoints, MdnsDiscovery, MDNS_SERVICE_TYPE};
pub use error::SyncError;
pub use identity::{DeviceIdentity, PeerInfo};
pub use pairing::{
    detect_local_ipv4s, generate_pin, is_tailscale_ipv4, LocalEndpoints, PairingCode, PairingOffer,
    PairingUri, QrMatrix, MAX_PIN_ATTEMPTS, PAIRING_EXPIRY,
};
pub use protocol::{
    fetch_blob, handle_message, lww_wins, recv_message, send_message, sha256_hex, ApplyStats,
    SyncClip, SyncCollection, SyncCollectionItem, SyncDelta, SyncMessage, SyncStore,
};
pub use tailscale::{
    parse_tailscale_status_json, query_tailscale_status, TailscalePeer, TailscaleSelf,
    TailscaleSnapshot, DEFAULT_SYNC_PORT,
};
pub use transport::{
    connect_paired_client, connect_paired_server, pair_as_client, pair_as_server,
    tailscale_connect_client, tailscale_connect_server, EncryptedChannel, MAX_FRAME_LEN,
};

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
    use std::thread;
    use std::time::{Duration, Instant};

    use glaze_core::model::{Clip, ClipKind};

    use super::*;

    fn sample_clip(id: &str, text: &str, hash: &str, updated_at_ms: i64) -> Clip {
        Clip {
            id: id.to_string(),
            content_hash: hash.to_string(),
            kind: ClipKind::Text,
            text_content: Some(text.to_string()),
            preview: text.to_string(),
            source_app: Some("Notes".to_string()),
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
            created_at_ms: 1_000,
            updated_at_ms,
        }
    }

    #[test]
    fn tailscale_ipv4_detection() {
        assert!(is_tailscale_ipv4(Ipv4Addr::new(100, 64, 0, 1)));
        assert!(is_tailscale_ipv4(Ipv4Addr::new(100, 100, 100, 100)));
        assert!(is_tailscale_ipv4(Ipv4Addr::new(100, 127, 255, 254)));
        assert!(!is_tailscale_ipv4(Ipv4Addr::new(100, 63, 255, 255)));
        assert!(!is_tailscale_ipv4(Ipv4Addr::new(100, 128, 0, 1)));
        assert!(!is_tailscale_ipv4(Ipv4Addr::new(192, 168, 1, 10)));
        assert!(!is_tailscale_ipv4(Ipv4Addr::LOCALHOST));
    }

    #[test]
    fn pairing_offer_code_and_uri_roundtrip() {
        let id = DeviceIdentity::generate("mac-peer").unwrap();
        let eps: Vec<SocketAddr> = vec![
            "192.168.1.42:49200".parse().unwrap(),
            "100.88.12.34:49200".parse().unwrap(),
        ];
        let offer = PairingOffer::create(&id, eps.clone()).unwrap();
        assert_eq!(offer.pin.len(), 6);
        assert!(offer.qr.size > 0);

        let parsed_code = PairingCode::parse(&offer.compact_code).unwrap();
        assert_eq!(parsed_code.addr, eps[0]);
        assert_eq!(parsed_code.pin, offer.pin);

        let parsed_uri = PairingUri::parse(&offer.uri).unwrap();
        assert_eq!(parsed_uri.version, 1);
        assert_eq!(parsed_uri.device_id, "mac-peer");
        assert_eq!(parsed_uri.public_key, id.public_key_bytes());
        assert_eq!(parsed_uri.pin, offer.pin);
        assert_eq!(parsed_uri.endpoints, eps);
    }

    #[test]
    fn mdns_stays_idle_when_unpaired() {
        let mut mdns = MdnsDiscovery::new();
        assert!(!mdns.is_running());
        mdns.sync_lifecycle(0, false).unwrap();
        assert!(!mdns.is_running());
    }

    #[test]
    fn localhost_tcp_mac_win_pairing_delta_tombstone_lww_and_blob() {
        let mac_id = DeviceIdentity::generate("mac-peer").unwrap();
        let win_id = DeviceIdentity::generate("win-peer").unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let mut offer = PairingOffer::create(&mac_id, vec![addr]).unwrap();
        let correct_pin = offer.pin.clone();
        let wrong_pin = if correct_pin == "000000" {
            "999999".to_string()
        } else {
            "000000".to_string()
        };
        let mac_pk = mac_id.public_key_bytes();

        // Spawn mac-peer server thread:
        // 1. Expect 1 failed pairing attempt (wrong PIN) -> rejected immediately.
        // 2. Expect 1 valid pairing attempt -> pins win-peer.
        // 3. Expect 1 paired sync session -> exchanges delta, tombstone, LWW conflict, and blob.
        let server_handle = thread::spawn(move || {
            // Attempt 1: wrong PIN
            let (stream1, _) = listener.accept().unwrap();
            let err = pair_as_server(stream1, &mac_id, &mut offer)
                .err()
                .expect("wrong PIN must fail");
            assert!(matches!(err, SyncError::InvalidPin));
            assert_eq!(offer.failed_attempts, 1);

            // Attempt 2: correct PIN
            let (stream2, _) = listener.accept().unwrap();
            let (win_peer, mut pair_chan) = pair_as_server(stream2, &mac_id, &mut offer).unwrap();
            assert_eq!(win_peer.device_id, "win-peer");

            // Exchange a quick encrypted ping over the pairing channel to verify XChaCha20-Poly1305
            let ping = pair_chan.recv_frame().unwrap();
            assert_eq!(ping, b"paired-ok");
            pair_chan.send_frame(b"pong-ok").unwrap();
            drop(pair_chan);

            // Prepare mac-peer store with a clip + a conflicting clip + a blob
            let mut mac_store = SyncStore::new("mac-peer");
            mac_store.upsert_local_clip(sample_clip("clip-1", "hello from mac", "h1", 2_000));
            // Conflicting clip-conflict: mac has older timestamp 3000 vs win 4000
            mac_store.upsert_local_clip(sample_clip(
                "clip-conflict",
                "mac older version",
                "hc-mac",
                3_000,
            ));
            // Equal timestamp tie-breaker: "win-peer" > "mac-peer" lexicographically
            mac_store.upsert_local_clip(sample_clip(
                "clip-tie",
                "mac tie version",
                "ht-mac",
                5_000,
            ));
            // Clip to be tombstoned
            mac_store.upsert_local_clip(sample_clip("clip-del", "to delete", "hd1", 2_500));
            mac_store.tombstone_local_clip("clip-del", 2_600);
            let blob_hash = mac_store.put_blob(b"png-binary-payload-12345".to_vec());

            let mut known = HashMap::new();
            known.insert(win_peer.device_id.clone(), win_peer);

            // Paired sync session
            let (stream3, _) = listener.accept().unwrap();
            let (_peer, mut chan) = connect_paired_server(stream3, &mac_id, &known).unwrap();

            // Receive win-peer delta and ack
            let msg1 = recv_message(&mut chan).unwrap();
            handle_message(&mut chan, &mut mac_store, msg1).unwrap();

            // Send mac-peer delta and receive ack
            send_message(&mut chan, &SyncMessage::Delta(mac_store.build_delta())).unwrap();
            let ack = recv_message(&mut chan).unwrap();
            assert!(matches!(ack, SyncMessage::DeltaAck { .. }));

            // Serve blob request
            let blob_req = recv_message(&mut chan).unwrap();
            handle_message(&mut chan, &mut mac_store, blob_req).unwrap();

            (mac_store, blob_hash)
        });

        // Client (win-peer) Step 1: Wrong PIN must be rejected
        let s1 = TcpStream::connect(addr).unwrap();
        let wrong_res = pair_as_client(s1, &win_id, &wrong_pin, Some(mac_pk));
        assert!(matches!(wrong_res, Err(SyncError::InvalidPin)));

        // Client (win-peer) Step 2: Valid PIN succeeds and pins mac-peer
        let s2 = TcpStream::connect(addr).unwrap();
        let (mac_peer, mut pair_chan) =
            pair_as_client(s2, &win_id, &correct_pin, Some(mac_pk)).unwrap();
        assert_eq!(mac_peer.device_id, "mac-peer");
        assert_eq!(mac_peer.public_key, mac_pk);
        pair_chan.send_frame(b"paired-ok").unwrap();
        assert_eq!(pair_chan.recv_frame().unwrap(), b"pong-ok");
        drop(pair_chan);

        // Client (win-peer) Step 3: Paired sync session (< 500 ms)
        let sync_start = Instant::now();
        let mut win_store = SyncStore::new("win-peer");
        win_store.upsert_local_clip(sample_clip(
            "clip-conflict",
            "win newer version",
            "hc-win",
            4_000,
        ));
        win_store.upsert_local_clip(sample_clip("clip-tie", "win tie version", "ht-win", 5_000));

        let s3 = dial_endpoints(&[addr], Duration::from_secs(2)).unwrap();
        let (_peer, mut chan) = connect_paired_client(s3, &win_id, &mac_peer).unwrap();

        // Push win-peer delta
        send_message(&mut chan, &SyncMessage::Delta(win_store.build_delta())).unwrap();
        let ack = recv_message(&mut chan).unwrap();
        assert!(matches!(ack, SyncMessage::DeltaAck { .. }));

        // Receive mac-peer delta and ack
        let msg = recv_message(&mut chan).unwrap();
        handle_message(&mut chan, &mut win_store, msg).unwrap();

        let elapsed = sync_start.elapsed();
        assert!(
            elapsed < Duration::from_millis(500),
            "delta sync took {elapsed:?}, expected < 500ms"
        );

        // Verify blob fetch with SHA-256 verification
        let expected_blob_hash = sha256_hex(b"png-binary-payload-12345");
        let fetched = fetch_blob(&mut chan, &mut win_store, &expected_blob_hash)
            .unwrap()
            .expect("blob should be present");
        assert_eq!(fetched, b"png-binary-payload-12345");

        let (mac_store, server_blob_hash) = server_handle.join().unwrap();
        assert_eq!(server_blob_hash, expected_blob_hash);

        // Verify delta clip synced
        assert_eq!(
            win_store
                .clips
                .get("clip-1")
                .unwrap()
                .clip
                .text_content
                .as_deref(),
            Some("hello from mac")
        );
        // Verify tombstone synced
        assert_eq!(
            win_store.clips.get("clip-del").unwrap().deleted_at_ms,
            Some(2_600)
        );
        // Verify LWW conflict resolution on both peers (newer updated_at wins)
        assert_eq!(
            mac_store
                .clips
                .get("clip-conflict")
                .unwrap()
                .clip
                .text_content
                .as_deref(),
            Some("win newer version")
        );
        assert_eq!(
            win_store
                .clips
                .get("clip-conflict")
                .unwrap()
                .clip
                .text_content
                .as_deref(),
            Some("win newer version")
        );
        // Verify LWW tie-breaker by device_id ("win-peer" > "mac-peer")
        assert_eq!(
            mac_store
                .clips
                .get("clip-tie")
                .unwrap()
                .clip
                .text_content
                .as_deref(),
            Some("win tie version")
        );
        assert_eq!(
            win_store
                .clips
                .get("clip-tie")
                .unwrap()
                .clip
                .text_content
                .as_deref(),
            Some("win tie version")
        );
    }

    #[test]
    fn tailscale_zero_config_handshake_verifies_trust_token_and_secret_roundtrips() {
        let mac_id = DeviceIdentity::generate("macos-aabbccdd").unwrap();
        let saved = mac_id.secret_key_b64u();
        let parsed = DeviceIdentity::parse_secret_key_b64u(&saved).unwrap();
        let restored = DeviceIdentity::from_secret_bytes("macos-aabbccdd", *parsed);
        assert_eq!(mac_id.public_key_bytes(), restored.public_key_bytes());

        let win_id = DeviceIdentity::generate("windows-11223344").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let token = "ts:6801320090601502:example.tailnet".to_string();
        let server_token = token.clone();
        let server = thread::spawn(move || {
            // Attempt 1: wrong token rejected
            let (s1, _) = listener.accept().unwrap();
            assert!(tailscale_connect_server(s1, &restored, &server_token).is_err());
            // Attempt 2: matching token succeeds & exchanges encrypted frame
            let (s2, _) = listener.accept().unwrap();
            let (peer, mut chan) = tailscale_connect_server(s2, &restored, &server_token).unwrap();
            assert_eq!(peer.device_id, "windows-11223344");
            let msg = chan.recv_frame().unwrap();
            assert_eq!(msg, b"hello-tailscale");
            chan.send_frame(b"ack-tailscale").unwrap();
        });

        let c1 = TcpStream::connect(addr).unwrap();
        assert!(tailscale_connect_client(c1, &win_id, "ts:999:wrong").is_err());

        let c2 = TcpStream::connect(addr).unwrap();
        let (peer, mut chan) = tailscale_connect_client(c2, &win_id, &token).unwrap();
        assert_eq!(peer.device_id, "macos-aabbccdd");
        chan.send_frame(b"hello-tailscale").unwrap();
        assert_eq!(chan.recv_frame().unwrap(), b"ack-tailscale");

        server.join().unwrap();
    }
}
