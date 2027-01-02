//! Zero-config Tailscale peer discovery and same-account verification (ADR-042).
//!
//! Queries the local OS Tailscale daemon (`tailscale status --json`) with zero extra
//! dependencies and zero cloud calls. Only desktop peers (`macos` / `windows`) belonging
//! to the exact same Tailscale `UserID` are eligible for zero-config auto-sync.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::process::Command;

use serde::Deserialize;

use crate::error::SyncError;
use crate::pairing::is_tailscale_ipv4;

/// Default fixed TCP port used for GlazeClip Tailscale & LAN peer-to-peer sync.
pub const DEFAULT_SYNC_PORT: u16 = 49200;

/// Metadata for the local Tailscale node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleSelf {
    pub user_id: u64,
    pub tailnet_name: String,
    pub host_name: String,
    pub os: String,
    pub ipv4: Ipv4Addr,
}

/// Metadata for a desktop peer on the same Tailscale account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscalePeer {
    pub host_name: String,
    pub os: String,
    pub ipv4: Ipv4Addr,
    pub online: bool,
    pub user_id: u64,
}

/// Verified snapshot of local Tailscale connectivity and eligible same-user desktop peers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleSnapshot {
    pub self_node: TailscaleSelf,
    pub same_user_peers: Vec<TailscalePeer>,
}

impl TailscaleSnapshot {
    /// Deterministic domain-bound trust token shared exclusively by nodes under the same
    /// Tailscale account and tailnet.
    pub fn trust_token(&self) -> String {
        format!(
            "ts:{}:{}",
            self.self_node.user_id, self.self_node.tailnet_name
        )
    }

    /// Returns the matching same-user desktop peer for `ip`, if `ip` is a valid Tailscale
    /// CGNAT IPv4 (`100.64.0.0/10`) owned by the exact same Tailscale `UserID`.
    pub fn verify_same_user_peer_ip(&self, ip: Ipv4Addr) -> Option<&TailscalePeer> {
        if !is_tailscale_ipv4(ip) {
            return None;
        }
        self.same_user_peers
            .iter()
            .find(|p| p.ipv4 == ip && p.user_id == self.self_node.user_id)
    }

    /// Iterates currently online same-user desktop peers (`macos` / `windows`).
    pub fn online_peers(&self) -> impl Iterator<Item = &TailscalePeer> {
        self.same_user_peers.iter().filter(|p| p.online)
    }
}

#[derive(Debug, Deserialize)]
struct RawTailscaleStatus {
    #[serde(rename = "BackendState", default)]
    backend_state: String,
    #[serde(rename = "CurrentTailnet", default)]
    current_tailnet: Option<RawTailnet>,
    #[serde(rename = "Self", default)]
    self_node: Option<RawPeerNode>,
    #[serde(rename = "Peer", default)]
    peers: Option<HashMap<String, RawPeerNode>>,
}

#[derive(Debug, Deserialize)]
struct RawTailnet {
    #[serde(rename = "Name", default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct RawPeerNode {
    #[serde(rename = "HostName", default)]
    host_name: String,
    #[serde(rename = "OS", default)]
    os: String,
    #[serde(rename = "Online", default)]
    online: bool,
    #[serde(rename = "UserID", default)]
    user_id: u64,
    #[serde(rename = "TailscaleIPs", default)]
    tailscale_ips: Vec<String>,
}

fn first_tailscale_ipv4(ips: &[String]) -> Option<Ipv4Addr> {
    ips.iter()
        .filter_map(|raw| raw.parse::<Ipv4Addr>().ok())
        .find(|&ip| is_tailscale_ipv4(ip))
}

fn is_glazeclip_desktop_os(os: &str) -> bool {
    let lower = os.trim().to_ascii_lowercase();
    lower == "macos" || lower == "windows"
}

/// Parses `tailscale status --json` output into a [`TailscaleSnapshot`].
///
/// Returns `Ok(None)` when Tailscale is stopped/logged-out or lacks a `100.64.0.0/10` IPv4.
pub fn parse_tailscale_status_json(json: &str) -> Result<Option<TailscaleSnapshot>, SyncError> {
    let raw: RawTailscaleStatus = serde_json::from_str(json)
        .map_err(|e| SyncError::Protocol(format!("invalid tailscale status json: {e}")))?;

    if !raw.backend_state.eq_ignore_ascii_case("Running") {
        return Ok(None);
    }
    let Some(self_raw) = raw.self_node else {
        return Ok(None);
    };
    let Some(self_ipv4) = first_tailscale_ipv4(&self_raw.tailscale_ips) else {
        return Ok(None);
    };
    if self_raw.user_id == 0 {
        return Ok(None);
    }

    let tailnet_name = raw
        .current_tailnet
        .map(|t| t.name)
        .unwrap_or_default()
        .trim()
        .to_string();

    let self_node = TailscaleSelf {
        user_id: self_raw.user_id,
        tailnet_name,
        host_name: self_raw.host_name.trim().to_string(),
        os: self_raw.os.trim().to_ascii_lowercase(),
        ipv4: self_ipv4,
    };

    let mut same_user_peers = Vec::new();
    if let Some(peer_map) = raw.peers {
        for peer in peer_map.into_values() {
            if peer.user_id != self_node.user_id {
                continue;
            }
            if !is_glazeclip_desktop_os(&peer.os) {
                continue;
            }
            let Some(peer_ip) = first_tailscale_ipv4(&peer.tailscale_ips) else {
                continue;
            };
            if peer_ip == self_node.ipv4 {
                continue;
            }
            same_user_peers.push(TailscalePeer {
                host_name: peer.host_name.trim().to_string(),
                os: peer.os.trim().to_ascii_lowercase(),
                ipv4: peer_ip,
                online: peer.online,
                user_id: peer.user_id,
            });
        }
    }

    // Online peers first, then deterministic alphabetical order by hostname.
    same_user_peers.sort_by(|a, b| {
        b.online
            .cmp(&a.online)
            .then_with(|| a.host_name.to_lowercase().cmp(&b.host_name.to_lowercase()))
            .then_with(|| a.ipv4.cmp(&b.ipv4))
    });

    Ok(Some(TailscaleSnapshot {
        self_node,
        same_user_peers,
    }))
}

/// Builds the `tailscale status --json` invocation for `bin`.
///
/// The macOS app bundle ships one binary for both GUI and CLI and picks the mode from its
/// environment. Started by launchd (login item, Finder), GlazeClip has no `TERM`/`SHLVL` to
/// pass on, so the binary would try to open the GUI and exit 0 with an error message instead of
/// JSON. `TAILSCALE_BE_CLI=1` forces CLI mode; other builds ignore it.
fn status_command(bin: &str) -> Command {
    let mut cmd = Command::new(bin);
    cmd.args(["status", "--json"]).env("TAILSCALE_BE_CLI", "1");
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Queries the local Tailscale daemon via the platform CLI (`status --json`).
///
/// Returns `None` gracefully when Tailscale is not installed, not running, or signed out.
pub fn query_tailscale_status() -> Option<TailscaleSnapshot> {
    let candidates: &[&str] = if cfg!(target_os = "macos") {
        &[
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
            "/opt/homebrew/bin/tailscale",
            "/usr/local/bin/tailscale",
            "tailscale",
        ]
    } else if cfg!(target_os = "windows") {
        &[
            r"C:\Program Files\Tailscale\tailscale.exe",
            r"C:\Program Files (x86)\Tailscale\tailscale.exe",
            "tailscale.exe",
        ]
    } else {
        &["tailscale"]
    };

    for &bin in candidates {
        let Ok(output) = status_command(bin).output() else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let Ok(stdout) = String::from_utf8(output.stdout) else {
            continue;
        };
        if let Ok(snapshot) = parse_tailscale_status_json(&stdout) {
            return snapshot;
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_command_forces_cli_mode_without_a_shell_environment() {
        let cmd = status_command("tailscale");
        assert!(cmd.get_args().eq(["status", "--json"]));
        assert!(cmd
            .get_envs()
            .any(|(k, v)| k == "TAILSCALE_BE_CLI" && v == Some("1".as_ref())));
    }

    #[test]
    fn parses_same_user_desktop_peers_and_filters_linux_and_other_users() {
        let sample = r#"{
            "BackendState": "Running",
            "CurrentTailnet": { "Name": "user@example.com" },
            "Self": {
                "HostName": "MacBook-Pro",
                "OS": "macOS",
                "Online": true,
                "UserID": 6801320090601502,
                "TailscaleIPs": ["100.75.2.78", "fd7a:115c:a1e0::6a37:24e"]
            },
            "Peer": {
                "node-win": {
                    "HostName": "adityahimaone",
                    "OS": "windows",
                    "Online": true,
                    "UserID": 6801320090601502,
                    "TailscaleIPs": ["100.122.101.28", "fd7a:115c:a1e0::f737:651c"]
                },
                "node-vps": {
                    "HostName": "instabox-vps-1",
                    "OS": "linux",
                    "Online": true,
                    "UserID": 6801320090601502,
                    "TailscaleIPs": ["100.108.18.9"]
                },
                "node-other-user": {
                    "HostName": "colleague-mac",
                    "OS": "macos",
                    "Online": true,
                    "UserID": 999999999,
                    "TailscaleIPs": ["100.90.1.2"]
                },
                "node-offline-mac": {
                    "HostName": "Mac-Mini",
                    "OS": "macOS",
                    "Online": false,
                    "UserID": 6801320090601502,
                    "TailscaleIPs": ["100.88.5.5"]
                }
            }
        }"#;

        let snap = parse_tailscale_status_json(sample).unwrap().unwrap();
        assert_eq!(snap.self_node.ipv4, Ipv4Addr::new(100, 75, 2, 78));
        assert_eq!(snap.trust_token(), "ts:6801320090601502:user@example.com");
        assert_eq!(snap.same_user_peers.len(), 2);
        // Online peer comes first
        assert_eq!(snap.same_user_peers[0].host_name, "adityahimaone");
        assert!(snap.same_user_peers[0].online);
        assert_eq!(snap.same_user_peers[1].host_name, "Mac-Mini");
        assert!(!snap.same_user_peers[1].online);

        // Verification accepts same-user desktop peer and rejects VPS & other-user peers
        assert!(snap
            .verify_same_user_peer_ip(Ipv4Addr::new(100, 122, 101, 28))
            .is_some());
        assert!(snap
            .verify_same_user_peer_ip(Ipv4Addr::new(100, 108, 18, 9))
            .is_none());
        assert!(snap
            .verify_same_user_peer_ip(Ipv4Addr::new(100, 90, 1, 2))
            .is_none());
        assert!(snap
            .verify_same_user_peer_ip(Ipv4Addr::new(192, 168, 1, 5))
            .is_none());
    }

    #[test]
    fn returns_none_when_tailscale_stopped() {
        let stopped = r#"{"BackendState":"Stopped","Self":null,"Peer":null}"#;
        assert!(parse_tailscale_status_json(stopped).unwrap().is_none());
    }
}
