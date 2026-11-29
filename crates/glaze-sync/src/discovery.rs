//! Lazy mDNS discovery (`_glazeclip._tcp.local.`) and direct TCP endpoint dialing.
//!
//! `MdnsDiscovery` is never started when `paired_peers == 0` and pairing is closed,
//! ensuring 0% idle CPU when unpaired.

use std::collections::HashMap;
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};

use crate::error::SyncError;

/// mDNS service type advertised by GlazeClip peers.
pub const MDNS_SERVICE_TYPE: &str = "_glazeclip._tcp.local.";

/// Lazily-started mDNS discovery daemon.
#[derive(Default)]
pub struct MdnsDiscovery {
    daemon: Option<ServiceDaemon>,
    registered_fullname: Option<String>,
}

impl MdnsDiscovery {
    pub const fn new() -> Self {
        Self {
            daemon: None,
            registered_fullname: None,
        }
    }

    /// Returns `true` if the mDNS background daemon is currently running.
    pub const fn is_running(&self) -> bool {
        self.daemon.is_some()
    }

    /// Synchronizes mDNS lifecycle with sync state: starts only when `paired_peer_count > 0 || pairing_open`,
    /// and shuts down immediately when both are false (0% idle CPU when unpaired).
    pub fn sync_lifecycle(
        &mut self,
        paired_peer_count: usize,
        pairing_open: bool,
    ) -> Result<(), SyncError> {
        if paired_peer_count > 0 || pairing_open {
            self.ensure_started()?;
        } else {
            self.stop();
        }
        Ok(())
    }

    /// Lazily starts the `mdns-sd` daemon if not already running.
    pub fn ensure_started(&mut self) -> Result<(), SyncError> {
        if self.daemon.is_none() {
            let daemon = ServiceDaemon::new()
                .map_err(|e| SyncError::Mdns(format!("failed to start mdns daemon: {e}")))?;
            self.daemon = Some(daemon);
        }
        Ok(())
    }

    /// Advertises this device on `_glazeclip._tcp.local.`.
    pub fn register_service(&mut self, device_id: &str, port: u16) -> Result<(), SyncError> {
        self.ensure_started()?;
        let daemon = self
            .daemon
            .as_ref()
            .ok_or_else(|| SyncError::Mdns("daemon not started".into()))?;
        let host = format!("{device_id}.local.");
        let mut props = HashMap::new();
        props.insert("id".to_string(), device_id.to_string());
        let info = ServiceInfo::new(MDNS_SERVICE_TYPE, device_id, &host, "", port, props)
            .map_err(|e| SyncError::Mdns(format!("invalid service info: {e}")))?
            .enable_addr_auto();
        let fullname = info.get_fullname().to_string();
        daemon
            .register(info)
            .map_err(|e| SyncError::Mdns(format!("register failed: {e}")))?;
        self.registered_fullname = Some(fullname);
        Ok(())
    }

    /// Performs a bounded browse for `_glazeclip._tcp.local.` peers.
    pub fn browse_once(
        &self,
        timeout: Duration,
    ) -> Result<Vec<(String, Vec<SocketAddr>)>, SyncError> {
        let Some(daemon) = self.daemon.as_ref() else {
            return Ok(Vec::new());
        };
        let rx = daemon
            .browse(MDNS_SERVICE_TYPE)
            .map_err(|e| SyncError::Mdns(format!("browse failed: {e}")))?;
        let mut found = Vec::new();
        if let Ok(ServiceEvent::ServiceResolved(info)) = rx.recv_timeout(timeout) {
            let id = info
                .get_property_val_str("id")
                .unwrap_or_else(|| info.get_fullname())
                .to_string();
            let port = info.get_port();
            let addrs = info
                .get_addresses()
                .iter()
                .map(|ip| SocketAddr::new(*ip, port))
                .collect();
            found.push((id, addrs));
        }
        let _ = daemon.stop_browse(MDNS_SERVICE_TYPE);
        Ok(found)
    }

    /// Shuts down the mDNS daemon cleanly.
    pub fn stop(&mut self) {
        if let Some(daemon) = self.daemon.take() {
            if let Some(fullname) = self.registered_fullname.take() {
                let _ = daemon.unregister(&fullname);
            }
            let _ = daemon.shutdown();
        }
    }
}

impl Drop for MdnsDiscovery {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Dials the first reachable endpoint (LAN or Tailscale) using `TcpStream::connect_timeout`.
pub fn dial_endpoints(endpoints: &[SocketAddr], timeout: Duration) -> Result<TcpStream, SyncError> {
    let mut last_err = None;
    for &addr in endpoints {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => return Ok(stream),
            Err(err) => last_err = Some(err),
        }
    }
    Err(SyncError::Io(last_err.unwrap_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "no endpoints provided")
    })))
}
