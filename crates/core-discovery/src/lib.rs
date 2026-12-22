use deskmesh_protocol::{Arch, NodeId, OsKind};
use mdns_sd::{Receiver, ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use thiserror::Error;
use tracing::{debug, warn};

/// DNS-SD / mDNS service type advertised by DeskMesh nodes on the local network.
pub const MDNS_SERVICE_TYPE: &str = "_deskmesh._tcp.local.";

/// Default UDP port for QUIC transport.
pub const DEFAULT_QUIC_PORT: u16 = 48120;

/// TXT record key names as specified in `docs/PROTOCOL.md`.
pub const TXT_KEY_ID: &str = "id";
pub const TXT_KEY_NAME: &str = "name";
pub const TXT_KEY_OS: &str = "os";
pub const TXT_KEY_ARCH: &str = "arch";
pub const TXT_KEY_FP: &str = "fp";
pub const TXT_KEY_VER: &str = "ver";

/// Errors raised by LAN discovery backends.
#[derive(Debug, Error)]
pub enum DiscoveryError {
    #[error("discovery backend unavailable: {0}")]
    Unavailable(String),
    #[error("invalid peer announcement: {0}")]
    InvalidAnnouncement(String),
}

/// A peer discovered on the LAN via mDNS or entered manually (e.g., Tailscale IP).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredPeer {
    pub id: NodeId,
    pub name: String,
    pub os: OsKind,
    pub arch: Arch,
    pub short_fingerprint: String,
    pub protocol_version: String,
    pub addr: SocketAddr,
}

/// Events emitted by a `DiscoveryBackend`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryEvent {
    PeerFound(DiscoveredPeer),
    PeerLost(NodeId),
}

/// Platform-agnostic interface for advertising and browsing DeskMesh peers.
pub trait DiscoveryBackend: Send + Sync {
    fn advertise(&self, peer: &DiscoveredPeer) -> Result<(), DiscoveryError>;
    fn stop_advertising(&self) -> Result<(), DiscoveryError>;
    fn poll_events(&self) -> Result<Vec<DiscoveryEvent>, DiscoveryError>;
}

fn os_to_txt(os: OsKind) -> &'static str {
    match os {
        OsKind::MacOs => "macos",
        OsKind::Windows => "windows",
        OsKind::Linux => "linux",
    }
}

fn os_from_txt(raw: &str) -> Result<OsKind, DiscoveryError> {
    match raw.to_ascii_lowercase().as_str() {
        "macos" => Ok(OsKind::MacOs),
        "windows" => Ok(OsKind::Windows),
        "linux" => Ok(OsKind::Linux),
        other => Err(DiscoveryError::InvalidAnnouncement(format!(
            "unknown os value '{other}'"
        ))),
    }
}

fn arch_to_txt(arch: Arch) -> &'static str {
    match arch {
        Arch::Arm64 => "arm64",
        Arch::X86_64 => "x86_64",
    }
}

fn arch_from_txt(raw: &str) -> Result<Arch, DiscoveryError> {
    match raw.to_ascii_lowercase().as_str() {
        "arm64" => Ok(Arch::Arm64),
        "x86_64" => Ok(Arch::X86_64),
        other => Err(DiscoveryError::InvalidAnnouncement(format!(
            "unknown arch value '{other}'"
        ))),
    }
}

/// Encode a `DiscoveredPeer` into minimal DNS-SD TXT properties.
pub fn encode_txt_properties(peer: &DiscoveredPeer) -> HashMap<String, String> {
    let mut props = HashMap::with_capacity(6);
    props.insert(TXT_KEY_ID.to_string(), peer.id.as_str().to_string());
    props.insert(TXT_KEY_NAME.to_string(), peer.name.clone());
    props.insert(TXT_KEY_OS.to_string(), os_to_txt(peer.os).to_string());
    props.insert(TXT_KEY_ARCH.to_string(), arch_to_txt(peer.arch).to_string());
    props.insert(TXT_KEY_FP.to_string(), peer.short_fingerprint.clone());
    props.insert(TXT_KEY_VER.to_string(), peer.protocol_version.clone());
    props
}

/// Decode and validate DNS-SD TXT properties into a `DiscoveredPeer`.
pub fn decode_txt_properties(
    props: &HashMap<String, String>,
    addr: SocketAddr,
) -> Result<DiscoveredPeer, DiscoveryError> {
    let required = |key: &str| -> Result<String, DiscoveryError> {
        props
            .get(key)
            .filter(|v| !v.is_empty())
            .cloned()
            .ok_or_else(|| DiscoveryError::InvalidAnnouncement(format!("missing TXT key '{key}'")))
    };

    let id = NodeId::new(required(TXT_KEY_ID)?);
    let name = required(TXT_KEY_NAME)?;
    let os = os_from_txt(&required(TXT_KEY_OS)?)?;
    let arch = arch_from_txt(&required(TXT_KEY_ARCH)?)?;
    let short_fingerprint = required(TXT_KEY_FP)?;
    let protocol_version = required(TXT_KEY_VER)?;

    Ok(DiscoveredPeer {
        id,
        name,
        os,
        arch,
        short_fingerprint,
        protocol_version,
        addr,
    })
}

fn instance_id_from_fullname(fullname: &str) -> NodeId {
    let prefix = fullname
        .strip_suffix(MDNS_SERVICE_TYPE)
        .and_then(|s| s.strip_suffix('.'))
        .unwrap_or(fullname);
    NodeId::new(prefix)
}

/// Live mDNS / DNS-SD discovery backend built on `mdns-sd`.
pub struct MdnsDiscovery {
    daemon: ServiceDaemon,
    browse_rx: Mutex<Receiver<ServiceEvent>>,
    registered_fullname: Mutex<Option<String>>,
}

impl MdnsDiscovery {
    /// Start an mDNS daemon and begin browsing for `_deskmesh._tcp.local.`.
    pub fn new() -> Result<Self, DiscoveryError> {
        let daemon = ServiceDaemon::new()
            .map_err(|err| DiscoveryError::Unavailable(format!("failed to start mdns-sd: {err}")))?;
        let browse_rx = daemon.browse(MDNS_SERVICE_TYPE).map_err(|err| {
            DiscoveryError::Unavailable(format!("failed to browse {MDNS_SERVICE_TYPE}: {err}"))
        })?;

        Ok(Self {
            daemon,
            browse_rx: Mutex::new(browse_rx),
            registered_fullname: Mutex::new(None),
        })
    }

    fn host_name_for(peer: &DiscoveredPeer) -> String {
        let sanitized: String = peer
            .id
            .as_str()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let label = if sanitized.is_empty() {
            "deskmesh-node"
        } else {
            &sanitized
        };
        format!("{label}.local.")
    }
}

impl DiscoveryBackend for MdnsDiscovery {
    fn advertise(&self, peer: &DiscoveredPeer) -> Result<(), DiscoveryError> {
        let host_name = Self::host_name_for(peer);
        let props = encode_txt_properties(peer);
        let ip_str = if peer.addr.ip().is_unspecified() {
            String::new()
        } else {
            peer.addr.ip().to_string()
        };

        let mut info = ServiceInfo::new(
            MDNS_SERVICE_TYPE,
            peer.id.as_str(),
            &host_name,
            ip_str.as_str(),
            peer.addr.port(),
            props,
        )
        .map_err(|err| DiscoveryError::InvalidAnnouncement(err.to_string()))?;

        if peer.addr.ip().is_unspecified() {
            info = info.enable_addr_auto();
        }

        let fullname = info.get_fullname().to_string();
        self.daemon
            .register(info)
            .map_err(|err| DiscoveryError::Unavailable(format!("failed to register mDNS: {err}")))?;

        let mut guard = self
            .registered_fullname
            .lock()
            .map_err(|_| DiscoveryError::Unavailable("mDNS state lock poisoned".to_string()))?;
        *guard = Some(fullname);
        Ok(())
    }

    fn stop_advertising(&self) -> Result<(), DiscoveryError> {
        let fullname = {
            let mut guard = self
                .registered_fullname
                .lock()
                .map_err(|_| DiscoveryError::Unavailable("mDNS state lock poisoned".to_string()))?;
            guard.take()
        };

        if let Some(name) = fullname {
            self.daemon.unregister(&name).map_err(|err| {
                DiscoveryError::Unavailable(format!("failed to unregister mDNS: {err}"))
            })?;
        }
        Ok(())
    }

    fn poll_events(&self) -> Result<Vec<DiscoveryEvent>, DiscoveryError> {
        let rx = self
            .browse_rx
            .lock()
            .map_err(|_| DiscoveryError::Unavailable("mDNS receiver lock poisoned".to_string()))?;

        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            match event {
                ServiceEvent::ServiceResolved(info) => {
                    let chosen_ip: Option<IpAddr> = info
                        .get_addresses_v4()
                        .into_iter()
                        .next()
                        .map(IpAddr::V4)
                        .or_else(|| {
                            info.get_addresses()
                                .iter()
                                .next()
                                .map(|scoped| scoped.to_ip_addr())
                        });

                    let Some(ip) = chosen_ip else {
                        debug!(fullname = %info.get_fullname(), "ignoring mDNS peer without IP");
                        continue;
                    };

                    let mut props = HashMap::new();
                    for prop in info.get_properties().iter() {
                        props.insert(prop.key().to_string(), prop.val_str().to_string());
                    }

                    let addr = SocketAddr::new(ip, info.get_port());
                    match decode_txt_properties(&props, addr) {
                        Ok(peer) => events.push(DiscoveryEvent::PeerFound(peer)),
                        Err(err) => warn!(
                            fullname = %info.get_fullname(),
                            error = %err,
                            "ignoring malformed DeskMesh mDNS announcement"
                        ),
                    }
                }
                ServiceEvent::ServiceRemoved(_, fullname) => {
                    events.push(DiscoveryEvent::PeerLost(instance_id_from_fullname(&fullname)));
                }
                _ => {}
            }
        }
        Ok(events)
    }
}

impl Drop for MdnsDiscovery {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.registered_fullname.lock() {
            if let Some(name) = guard.take() {
                let _ = self.daemon.unregister(&name);
            }
        }
        let _ = self.daemon.shutdown();
    }
}

/// Fallback discovery backend for manually entered endpoints (e.g., AP-isolated Wi-Fi or Tailscale).
#[derive(Default)]
pub struct ManualDiscovery {
    queue: Mutex<VecDeque<DiscoveryEvent>>,
    peers: Mutex<HashMap<String, DiscoveredPeer>>,
}

impl ManualDiscovery {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add or update a manually specified peer and enqueue a `PeerFound` event.
    pub fn add_peer(&self, peer: DiscoveredPeer) -> Result<(), DiscoveryError> {
        let mut peers = self
            .peers
            .lock()
            .map_err(|_| DiscoveryError::Unavailable("manual peer lock poisoned".to_string()))?;
        let mut queue = self
            .queue
            .lock()
            .map_err(|_| DiscoveryError::Unavailable("manual queue lock poisoned".to_string()))?;

        peers.insert(peer.id.as_str().to_string(), peer.clone());
        queue.push_back(DiscoveryEvent::PeerFound(peer));
        Ok(())
    }

    /// Remove a manually specified peer and enqueue a `PeerLost` event if present.
    pub fn remove_peer(&self, node_id: &NodeId) -> Result<(), DiscoveryError> {
        let mut peers = self
            .peers
            .lock()
            .map_err(|_| DiscoveryError::Unavailable("manual peer lock poisoned".to_string()))?;
        let mut queue = self
            .queue
            .lock()
            .map_err(|_| DiscoveryError::Unavailable("manual queue lock poisoned".to_string()))?;

        if peers.remove(node_id.as_str()).is_some() {
            queue.push_back(DiscoveryEvent::PeerLost(node_id.clone()));
        }
        Ok(())
    }

    /// Return all currently registered manual peers.
    pub fn list_peers(&self) -> Result<Vec<DiscoveredPeer>, DiscoveryError> {
        let peers = self
            .peers
            .lock()
            .map_err(|_| DiscoveryError::Unavailable("manual peer lock poisoned".to_string()))?;
        Ok(peers.values().cloned().collect())
    }
}

impl DiscoveryBackend for ManualDiscovery {
    fn advertise(&self, _peer: &DiscoveredPeer) -> Result<(), DiscoveryError> {
        Ok(())
    }

    fn stop_advertising(&self) -> Result<(), DiscoveryError> {
        Ok(())
    }

    fn poll_events(&self) -> Result<Vec<DiscoveryEvent>, DiscoveryError> {
        let mut queue = self
            .queue
            .lock()
            .map_err(|_| DiscoveryError::Unavailable("manual queue lock poisoned".to_string()))?;
        Ok(queue.drain(..).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_peer(os: OsKind, arch: Arch) -> DiscoveredPeer {
        DiscoveredPeer {
            id: NodeId::new("node-test-01"),
            name: "test-machine".to_string(),
            os,
            arch,
            short_fingerprint: "a1b2c3d4e5f6".to_string(),
            protocol_version: "0.1.0".to_string(),
            addr: "192.168.1.42:48120".parse().expect("valid socket addr"),
        }
    }

    #[test]
    fn service_type_matches_spec() {
        assert_eq!(MDNS_SERVICE_TYPE, "_deskmesh._tcp.local.");
    }

    #[test]
    fn txt_properties_roundtrip_all_platforms() {
        let cases = [
            (OsKind::MacOs, Arch::Arm64),
            (OsKind::Windows, Arch::X86_64),
            (OsKind::Linux, Arch::X86_64),
            (OsKind::Linux, Arch::Arm64),
        ];

        for (os, arch) in cases {
            let peer = sample_peer(os, arch);
            let encoded = encode_txt_properties(&peer);
            let decoded = decode_txt_properties(&encoded, peer.addr).expect("valid TXT roundtrip");
            assert_eq!(decoded, peer);
        }
    }

    #[test]
    fn txt_decode_rejects_missing_or_invalid_keys() {
        let peer = sample_peer(OsKind::Linux, Arch::X86_64);
        let mut missing_fp = encode_txt_properties(&peer);
        missing_fp.remove(TXT_KEY_FP);
        assert!(decode_txt_properties(&missing_fp, peer.addr).is_err());

        let mut bad_os = encode_txt_properties(&peer);
        bad_os.insert(TXT_KEY_OS.to_string(), "freebsd".to_string());
        assert!(decode_txt_properties(&bad_os, peer.addr).is_err());

        let mut bad_arch = encode_txt_properties(&peer);
        bad_arch.insert(TXT_KEY_ARCH.to_string(), "mips64".to_string());
        assert!(decode_txt_properties(&bad_arch, peer.addr).is_err());
    }

    #[test]
    fn manual_discovery_emits_found_and_lost_events() {
        let discovery = ManualDiscovery::new();
        let peer = sample_peer(OsKind::Windows, Arch::X86_64);

        discovery.add_peer(peer.clone()).expect("add peer");
        assert_eq!(discovery.list_peers().expect("list"), vec![peer.clone()]);
        assert_eq!(
            discovery.poll_events().expect("poll"),
            vec![DiscoveryEvent::PeerFound(peer.clone())]
        );
        assert!(discovery.poll_events().expect("poll empty").is_empty());

        discovery.remove_peer(&peer.id).expect("remove peer");
        assert!(discovery.list_peers().expect("list empty").is_empty());
        assert_eq!(
            discovery.poll_events().expect("poll lost"),
            vec![DiscoveryEvent::PeerLost(peer.id)]
        );
    }

    #[test]
    fn instance_id_extraction_strips_service_type() {
        assert_eq!(
            instance_id_from_fullname("win-test-01._deskmesh._tcp.local."),
            NodeId::new("win-test-01")
        );
    }
}
