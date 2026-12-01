//! Authenticated Noise-style TCP transport (zero `rustls`).
//!
//! - Pairing handshake: ephemeral + static X25519 ECDH -> HKDF-SHA256 -> mutual PIN-bound
//!   transcript HMAC (`HMAC-SHA256(transcript_key, pin)`), with 3-attempt rate limit & 5-min expiry.
//! - Paired session: static-ephemeral X25519 + HKDF-SHA256 -> directional `XChaCha20-Poly1305`
//!   length-prefixed frames (`u32 BE len || ciphertext`, `MAX_FRAME = 16 MiB`, monotonic counter nonces).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroize;

use crate::error::SyncError;
use crate::identity::{DeviceIdentity, PeerInfo};
use crate::pairing::PairingOffer;

/// Maximum encrypted frame payload length (16 MiB).
pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

/// Maximum handshake control frame length (64 KiB).
const MAX_HANDSHAKE_FRAME_LEN: usize = 64 * 1024;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Serialize, Deserialize)]
struct HelloMsg {
    device_id: String,
    static_pk: [u8; 32],
    ephemeral_pk: [u8; 32],
}

#[derive(Debug, Serialize, Deserialize)]
struct AuthMsg {
    mac: [u8; 32],
}

struct DerivedKeys {
    transcript_key: [u8; 32],
    c2s_key: [u8; 32],
    s2c_key: [u8; 32],
}

impl Drop for DerivedKeys {
    fn drop(&mut self) {
        self.transcript_key.zeroize();
        self.c2s_key.zeroize();
        self.s2c_key.zeroize();
    }
}

/// Encrypted bidirectional TCP channel using directional `XChaCha20-Poly1305` keys and monotonic nonces.
pub struct EncryptedChannel {
    stream: TcpStream,
    tx_cipher: XChaCha20Poly1305,
    rx_cipher: XChaCha20Poly1305,
    tx_dir: u8,
    rx_dir: u8,
    tx_counter: u64,
    rx_counter: u64,
}

impl EncryptedChannel {
    fn new(stream: TcpStream, tx_key: [u8; 32], rx_key: [u8; 32], is_client: bool) -> Self {
        let tx_cipher = XChaCha20Poly1305::new((&tx_key).into());
        let rx_cipher = XChaCha20Poly1305::new((&rx_key).into());
        let (tx_dir, rx_dir) = if is_client {
            (0x01, 0x02)
        } else {
            (0x02, 0x01)
        };
        Self {
            stream,
            tx_cipher,
            rx_cipher,
            tx_dir,
            rx_dir,
            tx_counter: 0,
            rx_counter: 0,
        }
    }

    /// Encrypts and writes a length-prefixed frame (`u32 BE len || ciphertext`).
    pub fn send_frame(&mut self, plaintext: &[u8]) -> Result<(), SyncError> {
        let nonce = build_nonce(self.tx_dir, self.tx_counter);
        let ciphertext = self
            .tx_cipher
            .encrypt(&nonce, plaintext)
            .map_err(|e| SyncError::Crypto(format!("encrypt failed: {e}")))?;
        if ciphertext.len() > MAX_FRAME_LEN {
            return Err(SyncError::FrameTooLarge {
                len: ciphertext.len(),
                max: MAX_FRAME_LEN,
            });
        }
        self.tx_counter = self
            .tx_counter
            .checked_add(1)
            .ok_or_else(|| SyncError::Crypto("tx nonce counter overflow".into()))?;
        write_raw_frame(&mut self.stream, &ciphertext, MAX_FRAME_LEN)
    }

    /// Reads and decrypts a length-prefixed frame.
    pub fn recv_frame(&mut self) -> Result<Vec<u8>, SyncError> {
        let ciphertext = read_raw_frame(&mut self.stream, MAX_FRAME_LEN)?;
        let nonce = build_nonce(self.rx_dir, self.rx_counter);
        let plaintext = self
            .rx_cipher
            .decrypt(&nonce, ciphertext.as_ref())
            .map_err(|e| SyncError::Crypto(format!("decrypt failed: {e}")))?;
        self.rx_counter = self
            .rx_counter
            .checked_add(1)
            .ok_or_else(|| SyncError::Crypto("rx nonce counter overflow".into()))?;
        Ok(plaintext)
    }

    /// Returns a reference to the underlying `TcpStream`.
    pub fn stream(&self) -> &TcpStream {
        &self.stream
    }
}

fn build_nonce(direction: u8, counter: u64) -> XNonce {
    let mut bytes = [0u8; 24];
    bytes[0] = direction;
    bytes[16..24].copy_from_slice(&counter.to_be_bytes());
    XNonce::from(bytes)
}

fn write_raw_frame(
    stream: &mut TcpStream,
    payload: &[u8],
    max_len: usize,
) -> Result<(), SyncError> {
    if payload.len() > max_len {
        return Err(SyncError::FrameTooLarge {
            len: payload.len(),
            max: max_len,
        });
    }
    let len_be = (payload.len() as u32).to_be_bytes();
    stream.write_all(&len_be)?;
    stream.write_all(payload)?;
    stream.flush()?;
    Ok(())
}

fn read_raw_frame(stream: &mut TcpStream, max_len: usize) -> Result<Vec<u8>, SyncError> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf)?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > max_len {
        return Err(SyncError::FrameTooLarge { len, max: max_len });
    }
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf)?;
    Ok(buf)
}

fn generate_ephemeral() -> Result<(StaticSecret, PublicKey), SyncError> {
    let mut raw = [0u8; 32];
    getrandom::getrandom(&mut raw)
        .map_err(|e| SyncError::Crypto(format!("getrandom failed: {e}")))?;
    let secret = StaticSecret::from(raw);
    let public = PublicKey::from(&secret);
    raw.zeroize();
    Ok((secret, public))
}

fn derive_keys(
    ikm: &[u8],
    transcript_hash: &[u8; 32],
    info_domain: &[u8],
) -> Result<DerivedKeys, SyncError> {
    let hk = Hkdf::<Sha256>::new(Some(transcript_hash), ikm);
    let mut okm = [0u8; 96];
    hk.expand(info_domain, &mut okm)
        .map_err(|e| SyncError::Crypto(format!("hkdf expand failed: {e}")))?;

    let mut transcript_key = [0u8; 32];
    let mut c2s_key = [0u8; 32];
    let mut s2c_key = [0u8; 32];
    transcript_key.copy_from_slice(&okm[0..32]);
    c2s_key.copy_from_slice(&okm[32..64]);
    s2c_key.copy_from_slice(&okm[64..96]);
    okm.zeroize();

    Ok(DerivedKeys {
        transcript_key,
        c2s_key,
        s2c_key,
    })
}

fn compute_mac(key: &[u8; 32], label: &[u8], extra: &[u8]) -> Result<[u8; 32], SyncError> {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key)
        .map_err(|e| SyncError::Crypto(format!("hmac init failed: {e}")))?;
    mac.update(label);
    mac.update(extra);
    let out = mac.finalize().into_bytes();
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&out);
    Ok(arr)
}

fn verify_mac(
    key: &[u8; 32],
    label: &[u8],
    extra: &[u8],
    expected: &[u8; 32],
) -> Result<(), SyncError> {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key)
        .map_err(|e| SyncError::Crypto(format!("hmac init failed: {e}")))?;
    mac.update(label);
    mac.update(extra);
    mac.verify_slice(expected)
        .map_err(|_| SyncError::InvalidPin)
}

/// Server-side pairing handshake.
///
/// Enforces offer expiry and 3-attempt PIN rate limiting. Wrong PIN aborts immediately.
/// On success, pins the client's static X25519 public key and returns an `EncryptedChannel`.
pub fn pair_as_server(
    mut stream: TcpStream,
    identity: &DeviceIdentity,
    offer: &mut PairingOffer,
) -> Result<(PeerInfo, EncryptedChannel), SyncError> {
    offer.check_active()?;

    let client_hello_bytes = read_raw_frame(&mut stream, MAX_HANDSHAKE_FRAME_LEN)?;
    let client_hello: HelloMsg = serde_json::from_slice(&client_hello_bytes)
        .map_err(|e| SyncError::Protocol(format!("invalid client hello: {e}")))?;

    let (server_eph_secret, server_eph_pub) = generate_ephemeral()?;
    let server_hello = HelloMsg {
        device_id: identity.device_id.clone(),
        static_pk: identity.public_key_bytes(),
        ephemeral_pk: server_eph_pub.to_bytes(),
    };
    let server_hello_bytes = serde_json::to_vec(&server_hello)
        .map_err(|e| SyncError::Protocol(format!("serialize server hello: {e}")))?;
    write_raw_frame(&mut stream, &server_hello_bytes, MAX_HANDSHAKE_FRAME_LEN)?;

    let mut hasher = Sha256::new();
    hasher.update(b"glazeclip-pair-v1");
    hasher.update(&client_hello_bytes);
    hasher.update(&server_hello_bytes);
    let transcript_hash: [u8; 32] = hasher.finalize().into();

    let client_eph_pub = PublicKey::from(client_hello.ephemeral_pk);
    let client_static_pub = PublicKey::from(client_hello.static_pk);
    let ee = server_eph_secret.diffie_hellman(&client_eph_pub);
    let ss = identity.secret().diffie_hellman(&client_static_pub);

    let mut ikm = [0u8; 64];
    ikm[0..32].copy_from_slice(ee.as_bytes());
    ikm[32..64].copy_from_slice(ss.as_bytes());
    let keys = derive_keys(&ikm, &transcript_hash, b"glazeclip-pair-keys-v1")?;
    ikm.zeroize();

    let client_auth_bytes = read_raw_frame(&mut stream, MAX_HANDSHAKE_FRAME_LEN)?;
    let client_auth: AuthMsg = serde_json::from_slice(&client_auth_bytes)
        .map_err(|e| SyncError::Protocol(format!("invalid client auth: {e}")))?;

    if verify_mac(
        &keys.transcript_key,
        b"client-pin",
        offer.pin.as_bytes(),
        &client_auth.mac,
    )
    .is_err()
    {
        let _ = offer.record_failed_attempt();
        return Err(SyncError::InvalidPin);
    }

    let server_mac = compute_mac(&keys.transcript_key, b"server-pin", offer.pin.as_bytes())?;
    let server_auth = AuthMsg { mac: server_mac };
    let server_auth_bytes = serde_json::to_vec(&server_auth)
        .map_err(|e| SyncError::Protocol(format!("serialize server auth: {e}")))?;
    write_raw_frame(&mut stream, &server_auth_bytes, MAX_HANDSHAKE_FRAME_LEN)?;

    let peer_addr = stream.peer_addr().ok();
    let peer = PeerInfo {
        device_id: client_hello.device_id,
        public_key: client_hello.static_pk,
        endpoints: peer_addr.into_iter().collect(),
    };
    let channel = EncryptedChannel::new(stream, keys.s2c_key, keys.c2s_key, false);
    Ok((peer, channel))
}

/// Client-side pairing handshake.
pub fn pair_as_client(
    mut stream: TcpStream,
    identity: &DeviceIdentity,
    pin: &str,
    expected_server_pk: Option<[u8; 32]>,
) -> Result<(PeerInfo, EncryptedChannel), SyncError> {
    let (client_eph_secret, client_eph_pub) = generate_ephemeral()?;
    let client_hello = HelloMsg {
        device_id: identity.device_id.clone(),
        static_pk: identity.public_key_bytes(),
        ephemeral_pk: client_eph_pub.to_bytes(),
    };
    let client_hello_bytes = serde_json::to_vec(&client_hello)
        .map_err(|e| SyncError::Protocol(format!("serialize client hello: {e}")))?;
    write_raw_frame(&mut stream, &client_hello_bytes, MAX_HANDSHAKE_FRAME_LEN)?;

    let server_hello_bytes = read_raw_frame(&mut stream, MAX_HANDSHAKE_FRAME_LEN)?;
    let server_hello: HelloMsg = serde_json::from_slice(&server_hello_bytes)
        .map_err(|e| SyncError::Protocol(format!("invalid server hello: {e}")))?;

    if let Some(expected_pk) = expected_server_pk {
        if server_hello.static_pk != expected_pk {
            return Err(SyncError::Crypto(
                "server static public key does not match pairing URI".into(),
            ));
        }
    }

    let mut hasher = Sha256::new();
    hasher.update(b"glazeclip-pair-v1");
    hasher.update(&client_hello_bytes);
    hasher.update(&server_hello_bytes);
    let transcript_hash: [u8; 32] = hasher.finalize().into();

    let server_eph_pub = PublicKey::from(server_hello.ephemeral_pk);
    let server_static_pub = PublicKey::from(server_hello.static_pk);
    let ee = client_eph_secret.diffie_hellman(&server_eph_pub);
    let ss = identity.secret().diffie_hellman(&server_static_pub);

    let mut ikm = [0u8; 64];
    ikm[0..32].copy_from_slice(ee.as_bytes());
    ikm[32..64].copy_from_slice(ss.as_bytes());
    let keys = derive_keys(&ikm, &transcript_hash, b"glazeclip-pair-keys-v1")?;
    ikm.zeroize();

    let client_mac = compute_mac(&keys.transcript_key, b"client-pin", pin.as_bytes())?;
    let client_auth = AuthMsg { mac: client_mac };
    let client_auth_bytes = serde_json::to_vec(&client_auth)
        .map_err(|e| SyncError::Protocol(format!("serialize client auth: {e}")))?;
    write_raw_frame(&mut stream, &client_auth_bytes, MAX_HANDSHAKE_FRAME_LEN)?;

    let server_auth_bytes =
        read_raw_frame(&mut stream, MAX_HANDSHAKE_FRAME_LEN).map_err(|_| SyncError::InvalidPin)?;
    let server_auth: AuthMsg = serde_json::from_slice(&server_auth_bytes)
        .map_err(|e| SyncError::Protocol(format!("invalid server auth: {e}")))?;

    verify_mac(
        &keys.transcript_key,
        b"server-pin",
        pin.as_bytes(),
        &server_auth.mac,
    )?;

    let peer_addr = stream.peer_addr().ok();
    let peer = PeerInfo {
        device_id: server_hello.device_id,
        public_key: server_hello.static_pk,
        endpoints: peer_addr.into_iter().collect(),
    };
    let channel = EncryptedChannel::new(stream, keys.c2s_key, keys.s2c_key, true);
    Ok((peer, channel))
}

/// Server-side paired sync session handshake (static-ephemeral X25519 + HKDF-SHA256).
pub fn connect_paired_server(
    mut stream: TcpStream,
    identity: &DeviceIdentity,
    known_peers: &HashMap<String, PeerInfo>,
) -> Result<(PeerInfo, EncryptedChannel), SyncError> {
    let client_hello_bytes = read_raw_frame(&mut stream, MAX_HANDSHAKE_FRAME_LEN)?;
    let client_hello: HelloMsg = serde_json::from_slice(&client_hello_bytes)
        .map_err(|e| SyncError::Protocol(format!("invalid client hello: {e}")))?;

    let peer = known_peers
        .get(&client_hello.device_id)
        .ok_or_else(|| SyncError::UnknownPeer(client_hello.device_id.clone()))?
        .clone();
    if peer.public_key != client_hello.static_pk {
        return Err(SyncError::Crypto(
            "client static key does not match pinned peer key".into(),
        ));
    }

    let (server_eph_secret, server_eph_pub) = generate_ephemeral()?;
    let server_hello = HelloMsg {
        device_id: identity.device_id.clone(),
        static_pk: identity.public_key_bytes(),
        ephemeral_pk: server_eph_pub.to_bytes(),
    };
    let server_hello_bytes = serde_json::to_vec(&server_hello)
        .map_err(|e| SyncError::Protocol(format!("serialize server hello: {e}")))?;
    write_raw_frame(&mut stream, &server_hello_bytes, MAX_HANDSHAKE_FRAME_LEN)?;

    let mut hasher = Sha256::new();
    hasher.update(b"glazeclip-sync-v1");
    hasher.update(&client_hello_bytes);
    hasher.update(&server_hello_bytes);
    let transcript_hash: [u8; 32] = hasher.finalize().into();

    let client_eph_pub = PublicKey::from(client_hello.ephemeral_pk);
    let client_static_pub = PublicKey::from(peer.public_key);
    let ee = server_eph_secret.diffie_hellman(&client_eph_pub);
    let se = identity.secret().diffie_hellman(&client_eph_pub);
    let es = server_eph_secret.diffie_hellman(&client_static_pub);

    let mut ikm = [0u8; 96];
    ikm[0..32].copy_from_slice(ee.as_bytes());
    ikm[32..64].copy_from_slice(se.as_bytes());
    ikm[64..96].copy_from_slice(es.as_bytes());
    let keys = derive_keys(&ikm, &transcript_hash, b"glazeclip-sync-keys-v1")?;
    ikm.zeroize();

    let client_auth_bytes = read_raw_frame(&mut stream, MAX_HANDSHAKE_FRAME_LEN)?;
    let client_auth: AuthMsg = serde_json::from_slice(&client_auth_bytes)
        .map_err(|e| SyncError::Protocol(format!("invalid client auth: {e}")))?;
    verify_mac(
        &keys.transcript_key,
        b"sync-client",
        &transcript_hash,
        &client_auth.mac,
    )
    .map_err(|_| SyncError::Crypto("client session MAC verification failed".into()))?;

    let server_mac = compute_mac(&keys.transcript_key, b"sync-server", &transcript_hash)?;
    let server_auth_bytes = serde_json::to_vec(&AuthMsg { mac: server_mac })
        .map_err(|e| SyncError::Protocol(format!("serialize server auth: {e}")))?;
    write_raw_frame(&mut stream, &server_auth_bytes, MAX_HANDSHAKE_FRAME_LEN)?;

    let channel = EncryptedChannel::new(stream, keys.s2c_key, keys.c2s_key, false);
    Ok((peer, channel))
}

/// Client-side paired sync session handshake (static-ephemeral X25519 + HKDF-SHA256).
pub fn connect_paired_client(
    mut stream: TcpStream,
    identity: &DeviceIdentity,
    expected_peer: &PeerInfo,
) -> Result<(PeerInfo, EncryptedChannel), SyncError> {
    let (client_eph_secret, client_eph_pub) = generate_ephemeral()?;
    let client_hello = HelloMsg {
        device_id: identity.device_id.clone(),
        static_pk: identity.public_key_bytes(),
        ephemeral_pk: client_eph_pub.to_bytes(),
    };
    let client_hello_bytes = serde_json::to_vec(&client_hello)
        .map_err(|e| SyncError::Protocol(format!("serialize client hello: {e}")))?;
    write_raw_frame(&mut stream, &client_hello_bytes, MAX_HANDSHAKE_FRAME_LEN)?;

    let server_hello_bytes = read_raw_frame(&mut stream, MAX_HANDSHAKE_FRAME_LEN)?;
    let server_hello: HelloMsg = serde_json::from_slice(&server_hello_bytes)
        .map_err(|e| SyncError::Protocol(format!("invalid server hello: {e}")))?;

    if server_hello.device_id != expected_peer.device_id
        || server_hello.static_pk != expected_peer.public_key
    {
        return Err(SyncError::Crypto(
            "server identity does not match pinned peer".into(),
        ));
    }

    let mut hasher = Sha256::new();
    hasher.update(b"glazeclip-sync-v1");
    hasher.update(&client_hello_bytes);
    hasher.update(&server_hello_bytes);
    let transcript_hash: [u8; 32] = hasher.finalize().into();

    let server_eph_pub = PublicKey::from(server_hello.ephemeral_pk);
    let server_static_pub = PublicKey::from(expected_peer.public_key);
    let ee = client_eph_secret.diffie_hellman(&server_eph_pub);
    let se = client_eph_secret.diffie_hellman(&server_static_pub);
    let es = identity.secret().diffie_hellman(&server_eph_pub);

    let mut ikm = [0u8; 96];
    ikm[0..32].copy_from_slice(ee.as_bytes());
    ikm[32..64].copy_from_slice(se.as_bytes());
    ikm[64..96].copy_from_slice(es.as_bytes());
    let keys = derive_keys(&ikm, &transcript_hash, b"glazeclip-sync-keys-v1")?;
    ikm.zeroize();

    let client_mac = compute_mac(&keys.transcript_key, b"sync-client", &transcript_hash)?;
    let client_auth_bytes = serde_json::to_vec(&AuthMsg { mac: client_mac })
        .map_err(|e| SyncError::Protocol(format!("serialize client auth: {e}")))?;
    write_raw_frame(&mut stream, &client_auth_bytes, MAX_HANDSHAKE_FRAME_LEN)?;

    let server_auth_bytes = read_raw_frame(&mut stream, MAX_HANDSHAKE_FRAME_LEN)?;
    let server_auth: AuthMsg = serde_json::from_slice(&server_auth_bytes)
        .map_err(|e| SyncError::Protocol(format!("invalid server auth: {e}")))?;
    verify_mac(
        &keys.transcript_key,
        b"sync-server",
        &transcript_hash,
        &server_auth.mac,
    )
    .map_err(|_| SyncError::Crypto("server session MAC verification failed".into()))?;

    let channel = EncryptedChannel::new(stream, keys.c2s_key, keys.s2c_key, true);
    Ok((expected_peer.clone(), channel))
}

/// Server-side zero-config Tailscale trust handshake (ADR-042).
///
/// The caller MUST verify `stream.peer_addr()` against [`crate::TailscaleSnapshot::verify_same_user_peer_ip`]
/// before invoking this function. Runs ephemeral + static X25519 ECDH (`glazeclip-ts-v1`), binds
/// mutual HMACs to `trust_token` (`"ts:<user_id>:<tailnet>"`), and returns an `EncryptedChannel`
/// alongside the peer's authenticated `PeerInfo`.
pub fn tailscale_connect_server(
    mut stream: TcpStream,
    identity: &DeviceIdentity,
    trust_token: &str,
) -> Result<(PeerInfo, EncryptedChannel), SyncError> {
    let client_hello_bytes = read_raw_frame(&mut stream, MAX_HANDSHAKE_FRAME_LEN)?;
    let client_hello: HelloMsg = serde_json::from_slice(&client_hello_bytes)
        .map_err(|e| SyncError::Protocol(format!("invalid ts client hello: {e}")))?;

    let (server_eph_secret, server_eph_pub) = generate_ephemeral()?;
    let server_hello = HelloMsg {
        device_id: identity.device_id.clone(),
        static_pk: identity.public_key_bytes(),
        ephemeral_pk: server_eph_pub.to_bytes(),
    };
    let server_hello_bytes = serde_json::to_vec(&server_hello)
        .map_err(|e| SyncError::Protocol(format!("serialize ts server hello: {e}")))?;
    write_raw_frame(&mut stream, &server_hello_bytes, MAX_HANDSHAKE_FRAME_LEN)?;

    let mut hasher = Sha256::new();
    hasher.update(b"glazeclip-ts-v1");
    hasher.update(&client_hello_bytes);
    hasher.update(&server_hello_bytes);
    let transcript_hash: [u8; 32] = hasher.finalize().into();

    let client_eph_pub = PublicKey::from(client_hello.ephemeral_pk);
    let client_static_pub = PublicKey::from(client_hello.static_pk);
    let ee = server_eph_secret.diffie_hellman(&client_eph_pub);
    let ss = identity.secret().diffie_hellman(&client_static_pub);

    let mut ikm = [0u8; 64];
    ikm[0..32].copy_from_slice(ee.as_bytes());
    ikm[32..64].copy_from_slice(ss.as_bytes());
    let keys = derive_keys(&ikm, &transcript_hash, b"glazeclip-ts-keys-v1")?;
    ikm.zeroize();

    let client_auth_bytes = read_raw_frame(&mut stream, MAX_HANDSHAKE_FRAME_LEN)?;
    let client_auth: AuthMsg = serde_json::from_slice(&client_auth_bytes)
        .map_err(|e| SyncError::Protocol(format!("invalid ts client auth: {e}")))?;
    verify_mac(
        &keys.transcript_key,
        b"ts-client",
        trust_token.as_bytes(),
        &client_auth.mac,
    )
    .map_err(|_| SyncError::Crypto("tailscale trust token mismatch".into()))?;

    let server_mac = compute_mac(&keys.transcript_key, b"ts-server", trust_token.as_bytes())?;
    let server_auth_bytes = serde_json::to_vec(&AuthMsg { mac: server_mac })
        .map_err(|e| SyncError::Protocol(format!("serialize ts server auth: {e}")))?;
    write_raw_frame(&mut stream, &server_auth_bytes, MAX_HANDSHAKE_FRAME_LEN)?;

    let peer_addr = stream.peer_addr().ok();
    let peer = PeerInfo {
        device_id: client_hello.device_id,
        public_key: client_hello.static_pk,
        endpoints: peer_addr.into_iter().collect(),
    };
    let channel = EncryptedChannel::new(stream, keys.s2c_key, keys.c2s_key, false);
    Ok((peer, channel))
}

/// Client-side zero-config Tailscale trust handshake (ADR-042).
pub fn tailscale_connect_client(
    mut stream: TcpStream,
    identity: &DeviceIdentity,
    trust_token: &str,
) -> Result<(PeerInfo, EncryptedChannel), SyncError> {
    let (client_eph_secret, client_eph_pub) = generate_ephemeral()?;
    let client_hello = HelloMsg {
        device_id: identity.device_id.clone(),
        static_pk: identity.public_key_bytes(),
        ephemeral_pk: client_eph_pub.to_bytes(),
    };
    let client_hello_bytes = serde_json::to_vec(&client_hello)
        .map_err(|e| SyncError::Protocol(format!("serialize ts client hello: {e}")))?;
    write_raw_frame(&mut stream, &client_hello_bytes, MAX_HANDSHAKE_FRAME_LEN)?;

    let server_hello_bytes = read_raw_frame(&mut stream, MAX_HANDSHAKE_FRAME_LEN)?;
    let server_hello: HelloMsg = serde_json::from_slice(&server_hello_bytes)
        .map_err(|e| SyncError::Protocol(format!("invalid ts server hello: {e}")))?;

    let mut hasher = Sha256::new();
    hasher.update(b"glazeclip-ts-v1");
    hasher.update(&client_hello_bytes);
    hasher.update(&server_hello_bytes);
    let transcript_hash: [u8; 32] = hasher.finalize().into();

    let server_eph_pub = PublicKey::from(server_hello.ephemeral_pk);
    let server_static_pub = PublicKey::from(server_hello.static_pk);
    let ee = client_eph_secret.diffie_hellman(&server_eph_pub);
    let ss = identity.secret().diffie_hellman(&server_static_pub);

    let mut ikm = [0u8; 64];
    ikm[0..32].copy_from_slice(ee.as_bytes());
    ikm[32..64].copy_from_slice(ss.as_bytes());
    let keys = derive_keys(&ikm, &transcript_hash, b"glazeclip-ts-keys-v1")?;
    ikm.zeroize();

    let client_mac = compute_mac(&keys.transcript_key, b"ts-client", trust_token.as_bytes())?;
    let client_auth_bytes = serde_json::to_vec(&AuthMsg { mac: client_mac })
        .map_err(|e| SyncError::Protocol(format!("serialize ts client auth: {e}")))?;
    write_raw_frame(&mut stream, &client_auth_bytes, MAX_HANDSHAKE_FRAME_LEN)?;

    let server_auth_bytes = read_raw_frame(&mut stream, MAX_HANDSHAKE_FRAME_LEN)?;
    let server_auth: AuthMsg = serde_json::from_slice(&server_auth_bytes)
        .map_err(|e| SyncError::Protocol(format!("invalid ts server auth: {e}")))?;
    verify_mac(
        &keys.transcript_key,
        b"ts-server",
        trust_token.as_bytes(),
        &server_auth.mac,
    )
    .map_err(|_| SyncError::Crypto("tailscale server trust token mismatch".into()))?;

    let peer_addr = stream.peer_addr().ok();
    let peer = PeerInfo {
        device_id: server_hello.device_id,
        public_key: server_hello.static_pk,
        endpoints: peer_addr.into_iter().collect(),
    };
    let channel = EncryptedChannel::new(stream, keys.c2s_key, keys.s2c_key, true);
    Ok((peer, channel))
}
