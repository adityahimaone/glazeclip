//! Hybrid Desktop Pairing (ADR-009): LAN/Tailscale detection, PIN offers, compact codes, and QR URIs.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use qrcodegen::{QrCode, QrCodeEcc};

use crate::error::SyncError;
use crate::identity::DeviceIdentity;

/// Maximum number of failed PIN attempts before an offer is locked out.
pub const MAX_PIN_ATTEMPTS: u8 = 3;

/// Default lifetime of a pairing offer (5 minutes).
pub const PAIRING_EXPIRY: Duration = Duration::from_secs(300);

/// Returns `true` if `ip` falls inside Tailscale's CGNAT range `100.64.0.0/10`.
pub const fn is_tailscale_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 100 && (octets[1] & 0xC0) == 64
}

/// Detected local IPv4 addresses for pairing offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalEndpoints {
    pub lan: Vec<Ipv4Addr>,
    pub tailscale: Vec<Ipv4Addr>,
    pub preferred: Ipv4Addr,
}

impl LocalEndpoints {
    /// Builds `SocketAddr` list with preferred endpoint first, followed by remaining LAN and Tailscale addresses.
    pub fn socket_addrs(&self, port: u16) -> Vec<SocketAddr> {
        let mut out = Vec::new();
        out.push(SocketAddr::new(IpAddr::V4(self.preferred), port));
        for &ip in self.lan.iter().chain(self.tailscale.iter()) {
            let addr = SocketAddr::new(IpAddr::V4(ip), port);
            if !out.contains(&addr) {
                out.push(addr);
            }
        }
        out
    }
}

/// Pure-Rust detection of local LAN and Tailscale IPv4 addresses via UDP route probes.
pub fn detect_local_ipv4s() -> LocalEndpoints {
    let mut lan = Vec::new();
    let mut tailscale = Vec::new();

    // Probe Tailscale MagicDNS / CGNAT route (no packets are sent for UDP connect).
    if let Some(ip) = probe_udp_local_ipv4("100.100.100.100:80") {
        if is_tailscale_ipv4(ip) {
            tailscale.push(ip);
        } else if !ip.is_loopback() && !lan.contains(&ip) {
            lan.push(ip);
        }
    }

    // Probe default LAN egress route.
    for target in ["192.0.2.1:80", "8.8.8.8:80"] {
        if let Some(ip) = probe_udp_local_ipv4(target) {
            if is_tailscale_ipv4(ip) {
                if !tailscale.contains(&ip) {
                    tailscale.push(ip);
                }
            } else if !ip.is_loopback() && !lan.contains(&ip) {
                lan.push(ip);
            }
        }
    }

    let preferred = lan
        .first()
        .copied()
        .or_else(|| tailscale.first().copied())
        .unwrap_or(Ipv4Addr::LOCALHOST);

    LocalEndpoints {
        lan,
        tailscale,
        preferred,
    }
}

fn probe_udp_local_ipv4(target: &str) -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect(target).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if !v4.is_unspecified() => Some(v4),
        _ => None,
    }
}

/// Generated QR code matrix for UI rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    pub size: usize,
    pub modules: Vec<bool>,
}

impl QrMatrix {
    /// Encodes `text` into a QR matrix using medium error correction.
    pub fn encode(text: &str) -> Result<Self, SyncError> {
        let qr = QrCode::encode_text(text, QrCodeEcc::Medium)
            .map_err(|e| SyncError::Protocol(format!("QR encode failed: {e}")))?;
        let size = qr.size() as usize;
        let mut modules = Vec::with_capacity(size * size);
        for y in 0..qr.size() {
            for x in 0..qr.size() {
                modules.push(qr.get_module(x, y));
            }
        }
        Ok(Self { size, modules })
    }

    /// Returns `true` if the module at `(x, y)` is dark.
    pub fn get(&self, x: usize, y: usize) -> bool {
        if x < self.size && y < self.size {
            self.modules[y * self.size + x]
        } else {
            false
        }
    }
}

/// Generates a 6-digit CSPRNG PIN (`"000000"`..=`"999999"`) using rejection sampling.
pub fn generate_pin() -> Result<String, SyncError> {
    const LIMIT: u32 = 1_000_000;
    let threshold = u32::MAX - (u32::MAX % LIMIT);
    loop {
        let mut buf = [0u8; 4];
        getrandom::getrandom(&mut buf)
            .map_err(|e| SyncError::Crypto(format!("getrandom failed: {e}")))?;
        let val = u32::from_be_bytes(buf);
        if val < threshold {
            return Ok(format!("{:06}", val % LIMIT));
        }
    }
}

/// Active pairing offer hosted by a device waiting for a peer to pair.
#[derive(Debug, Clone)]
pub struct PairingOffer {
    pub device_id: String,
    pub public_key_b64u: String,
    pub pin: String,
    pub endpoints: Vec<SocketAddr>,
    pub compact_code: String,
    pub uri: String,
    pub qr: QrMatrix,
    pub created_at: Instant,
    pub expires_at: Instant,
    pub failed_attempts: u8,
}

impl PairingOffer {
    /// Creates a new pairing offer with a fresh CSPRNG 6-digit PIN, compact code, URI, and QR matrix.
    pub fn create(
        identity: &DeviceIdentity,
        endpoints: Vec<SocketAddr>,
    ) -> Result<Self, SyncError> {
        let pin = generate_pin()?;
        Self::with_pin_and_ttl(identity, endpoints, pin, PAIRING_EXPIRY)
    }

    /// Creates a pairing offer with an explicit PIN and TTL (useful for deterministic tests).
    pub fn with_pin_and_ttl(
        identity: &DeviceIdentity,
        endpoints: Vec<SocketAddr>,
        pin: String,
        ttl: Duration,
    ) -> Result<Self, SyncError> {
        validate_pin(&pin)?;
        if endpoints.is_empty() {
            return Err(SyncError::InvalidCode(
                "pairing offer requires at least one endpoint".to_string(),
            ));
        }

        let preferred = endpoints[0];
        let compact_code = format!("{preferred}#{pin}");
        let pk_b64u = identity.public_key_b64u();
        let ep_list = endpoints
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let uri = format!(
            "glazeclip://pair?v=1&id={}&pk={}&pin={}&ep={}",
            identity.device_id, pk_b64u, pin, ep_list
        );
        let qr = QrMatrix::encode(&uri)?;
        let now = Instant::now();

        Ok(Self {
            device_id: identity.device_id.clone(),
            public_key_b64u: pk_b64u,
            pin,
            endpoints,
            compact_code,
            uri,
            qr,
            created_at: now,
            expires_at: now + ttl,
            failed_attempts: 0,
        })
    }

    /// Returns `true` if the offer has expired.
    pub fn is_expired(&self) -> bool {
        Instant::now() >= self.expires_at
    }

    /// Returns `true` if the offer has reached the maximum failed PIN attempt limit.
    pub const fn is_rate_limited(&self) -> bool {
        self.failed_attempts >= MAX_PIN_ATTEMPTS
    }

    /// Validates that the offer is still active (not expired and not rate limited).
    pub fn check_active(&self) -> Result<(), SyncError> {
        if self.is_expired() {
            return Err(SyncError::OfferExpired);
        }
        if self.is_rate_limited() {
            return Err(SyncError::RateLimited);
        }
        Ok(())
    }

    /// Records a failed PIN attempt and returns `Err(SyncError::RateLimited)` once 3 failures occur.
    pub fn record_failed_attempt(&mut self) -> Result<(), SyncError> {
        self.failed_attempts = self.failed_attempts.saturating_add(1);
        if self.failed_attempts >= MAX_PIN_ATTEMPTS {
            Err(SyncError::RateLimited)
        } else {
            Ok(())
        }
    }
}

/// Parsed compact pairing code: `<ip>:<port>#<PIN>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingCode {
    pub addr: SocketAddr,
    pub pin: String,
}

impl PairingCode {
    /// Parses `<ip>:<port>#<PIN>`.
    pub fn parse(input: &str) -> Result<Self, SyncError> {
        let trimmed = input.trim();
        let (addr_str, pin_str) = trimmed
            .split_once('#')
            .ok_or_else(|| SyncError::InvalidCode("expected '<ip>:<port>#<pin>'".to_string()))?;
        let addr: SocketAddr = addr_str
            .parse()
            .map_err(|e| SyncError::InvalidCode(format!("invalid socket address: {e}")))?;
        validate_pin(pin_str)?;
        Ok(Self {
            addr,
            pin: pin_str.to_string(),
        })
    }
}

/// Parsed `glazeclip://pair?v=1&id=<dev>&pk=<b64u>&pin=<6d>&ep=<endpoints>` URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingUri {
    pub version: u8,
    pub device_id: String,
    pub public_key: [u8; 32],
    pub pin: String,
    pub endpoints: Vec<SocketAddr>,
}

impl PairingUri {
    /// Parses a `glazeclip://pair?...` URI.
    pub fn parse(input: &str) -> Result<Self, SyncError> {
        let trimmed = input.trim();
        let query = trimmed
            .strip_prefix("glazeclip://pair?")
            .ok_or_else(|| SyncError::InvalidUri("missing 'glazeclip://pair?' prefix".into()))?;

        let mut version: Option<u8> = None;
        let mut device_id: Option<String> = None;
        let mut pk_b64u: Option<String> = None;
        let mut pin: Option<String> = None;
        let mut endpoints: Vec<SocketAddr> = Vec::new();

        for pair in query.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (k, v) = pair
                .split_once('=')
                .ok_or_else(|| SyncError::InvalidUri(format!("malformed query param: {pair}")))?;
            match k {
                "v" => {
                    version = Some(
                        v.parse::<u8>()
                            .map_err(|_| SyncError::InvalidUri("invalid version".into()))?,
                    );
                }
                "id" => device_id = Some(v.to_string()),
                "pk" => pk_b64u = Some(v.to_string()),
                "pin" => pin = Some(v.to_string()),
                "ep" => {
                    for ep in v.split(',').filter(|s| !s.is_empty()) {
                        let addr: SocketAddr = ep
                            .parse()
                            .map_err(|e| SyncError::InvalidUri(format!("invalid endpoint: {e}")))?;
                        endpoints.push(addr);
                    }
                }
                _ => {}
            }
        }

        let version = version.ok_or_else(|| SyncError::InvalidUri("missing 'v'".into()))?;
        if version != 1 {
            return Err(SyncError::InvalidUri(format!(
                "unsupported pairing URI version {version}"
            )));
        }
        let device_id = device_id
            .filter(|s| !s.is_empty())
            .ok_or_else(|| SyncError::InvalidUri("missing 'id'".into()))?;
        let pk_str = pk_b64u.ok_or_else(|| SyncError::InvalidUri("missing 'pk'".into()))?;
        let public_key = DeviceIdentity::parse_public_key_b64u(&pk_str)
            .map_err(|e| SyncError::InvalidUri(e.to_string()))?;
        let pin = pin.ok_or_else(|| SyncError::InvalidUri("missing 'pin'".into()))?;
        validate_pin(&pin).map_err(|_| SyncError::InvalidUri("invalid 6-digit pin".into()))?;
        if endpoints.is_empty() {
            return Err(SyncError::InvalidUri("missing 'ep' endpoints".into()));
        }

        Ok(Self {
            version,
            device_id,
            public_key,
            pin,
            endpoints,
        })
    }
}

fn validate_pin(pin: &str) -> Result<(), SyncError> {
    if pin.len() == 6 && pin.bytes().all(|b| b.is_ascii_digit()) {
        Ok(())
    } else {
        Err(SyncError::InvalidPin)
    }
}
