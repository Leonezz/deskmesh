pub use deskmesh_protocol::DiscoveredPeer;
use deskmesh_protocol::{Arch, NodeId, OsKind};
use mdns_sd::{Receiver, ScopedIp, ServiceDaemon, ServiceEvent, ServiceInfo};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6};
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
        OsKind::Android => "android",
    }
}

fn os_from_txt(raw: &str) -> Result<OsKind, DiscoveryError> {
    match raw.to_ascii_lowercase().as_str() {
        "macos" => Ok(OsKind::MacOs),
        "windows" => Ok(OsKind::Windows),
        "linux" => Ok(OsKind::Linux),
        "android" => Ok(OsKind::Android),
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
        addresses: Vec::new(),
    })
}

/// Return `true` when `addr` is dialable without guessing an IPv6 link-local interface scope.
pub fn is_usable_peer_addr(addr: &SocketAddr) -> bool {
    if addr.ip().is_unspecified() || addr.port() == 0 {
        return false;
    }
    match addr {
        SocketAddr::V6(v6) if v6.ip().is_unicast_link_local() => v6.scope_id() != 0,
        _ => true,
    }
}

/// Ordering priority for candidate peer addresses (lower is preferred).
///
/// 0: routable/LAN IPv4, 1: global/ULA IPv6, 2: link-local IPv4, 3: scoped link-local IPv6.
pub fn addr_priority_rank(addr: &SocketAddr) -> u8 {
    match addr {
        SocketAddr::V4(v4) if !v4.ip().is_link_local() => 0,
        SocketAddr::V6(v6) if !v6.ip().is_unicast_link_local() => 1,
        SocketAddr::V4(_) => 2,
        SocketAddr::V6(_) => 3,
    }
}

/// Resolve a numeric IPv6 scope ID or OS interface name (e.g., `en0`, `eth0`) to an interface index.
pub fn resolve_interface_index(scope: &str) -> Option<u32> {
    let trimmed = scope.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(index) = trimmed.parse::<u32>() {
        return (index != 0).then_some(index);
    }
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .find(|iface| iface.name == trimmed)
        .and_then(|iface| iface.index)
        .filter(|index| *index != 0)
}

/// Parse an IPv4, IPv6, or scoped link-local IPv6 address (with numeric ID or interface name),
/// filling `default_port` when omitted. Rejects unspecified IPs, port 0, and unscoped `fe80::`.
pub fn parse_peer_socket_addr(raw: &str, default_port: u16) -> Option<SocketAddr> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(addr) = trimmed.parse::<SocketAddr>() {
        return is_usable_peer_addr(&addr).then_some(addr);
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        let addr = SocketAddr::new(ip, default_port);
        return is_usable_peer_addr(&addr).then_some(addr);
    }
    let (inner, port) = if let Some(rest) = trimmed.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = if after.is_empty() {
            default_port
        } else {
            after.strip_prefix(':')?.parse::<u16>().ok()?
        };
        (host, port)
    } else {
        (trimmed, default_port)
    };
    let (ip_part, scope_part) = inner.split_once('%')?;
    let ip = ip_part.parse::<Ipv6Addr>().ok()?;
    let scope_id = resolve_interface_index(scope_part)?;
    let addr = SocketAddr::V6(SocketAddrV6::new(
        ip,
        port,
        0,
        if ip.is_unicast_link_local() {
            scope_id
        } else {
            0
        },
    ));
    is_usable_peer_addr(&addr).then_some(addr)
}

/// Expand a legacy unscoped IPv6 link-local address across active non-loopback local interfaces.
pub fn expand_unscoped_link_local(addr: SocketAddr) -> Vec<SocketAddr> {
    if let SocketAddr::V6(v6) = addr
        && v6.ip().is_unicast_link_local()
        && v6.scope_id() == 0
    {
        if v6.port() == 0 {
            return Vec::new();
        }
        let mut indices: Vec<u32> = if_addrs::get_if_addrs()
            .unwrap_or_default()
            .into_iter()
            .filter(|iface| iface.is_oper_up() && !iface.is_loopback())
            .filter_map(|iface| iface.index)
            .filter(|idx| *idx != 0)
            .collect();
        indices.sort_unstable();
        indices.dedup();
        return indices
            .into_iter()
            .map(|idx| SocketAddr::V6(SocketAddrV6::new(*v6.ip(), v6.port(), 0, idx)))
            .collect();
    }
    if is_usable_peer_addr(&addr) {
        vec![addr]
    } else {
        Vec::new()
    }
}

/// Convert an `mdns-sd` `ScopedIp` into a dialable `SocketAddr`, preserving `scope_id` for `fe80::`.
pub fn scoped_ip_to_socket_addr(scoped: &ScopedIp, port: u16) -> Option<SocketAddr> {
    if port == 0 {
        return None;
    }
    match scoped {
        ScopedIp::V4(v4) => {
            let ip = *v4.addr();
            (!ip.is_loopback() && !ip.is_unspecified())
                .then_some(SocketAddr::new(IpAddr::V4(ip), port))
        }
        ScopedIp::V6(v6) => {
            let ip = *v6.addr();
            if ip.is_loopback() || ip.is_unspecified() {
                return None;
            }
            if ip.is_unicast_link_local() {
                let idx = v6.scope_id().index;
                (idx != 0).then_some(SocketAddr::V6(SocketAddrV6::new(ip, port, 0, idx)))
            } else {
                Some(SocketAddr::V6(SocketAddrV6::new(ip, port, 0, 0)))
            }
        }
        _ => None,
    }
}

/// Convert, prioritize, and deduplicate all usable addresses from a resolved mDNS announcement.
pub fn collect_resolved_addresses(addrs: &HashSet<ScopedIp>, port: u16) -> Vec<SocketAddr> {
    let mut out: Vec<SocketAddr> = addrs
        .iter()
        .filter_map(|scoped| scoped_ip_to_socket_addr(scoped, port))
        .collect();
    out.sort_by(|a, b| {
        addr_priority_rank(a)
            .cmp(&addr_priority_rank(b))
            .then_with(|| a.to_string().cmp(&b.to_string()))
    });
    out.dedup();
    out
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
        let daemon = ServiceDaemon::new().map_err(|err| {
            DiscoveryError::Unavailable(format!("failed to start mdns-sd: {err}"))
        })?;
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
        self.daemon.register(info).map_err(|err| {
            DiscoveryError::Unavailable(format!("failed to register mDNS: {err}"))
        })?;

        *self.registered_fullname.lock() = Some(fullname);
        Ok(())
    }

    fn stop_advertising(&self) -> Result<(), DiscoveryError> {
        let fullname = self.registered_fullname.lock().take();
        if let Some(name) = fullname {
            self.daemon.unregister(&name).map_err(|err| {
                DiscoveryError::Unavailable(format!("failed to unregister mDNS: {err}"))
            })?;
        }
        Ok(())
    }

    fn poll_events(&self) -> Result<Vec<DiscoveryEvent>, DiscoveryError> {
        let rx = self.browse_rx.lock();
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            match event {
                ServiceEvent::ServiceResolved(info) => {
                    let addresses =
                        collect_resolved_addresses(info.get_addresses(), info.get_port());
                    let Some(&primary) = addresses.first() else {
                        debug!(fullname = %info.get_fullname(), "ignoring mDNS peer without usable IP");
                        continue;
                    };

                    let mut props = HashMap::new();
                    for prop in info.get_properties().iter() {
                        props.insert(prop.key().to_string(), prop.val_str().to_string());
                    }

                    match decode_txt_properties(&props, primary) {
                        Ok(mut peer) => {
                            peer.addresses = addresses;
                            events.push(DiscoveryEvent::PeerFound(peer));
                        }
                        Err(err) => warn!(
                            fullname = %info.get_fullname(),
                            error = %err,
                            "ignoring malformed DeskMesh mDNS announcement"
                        ),
                    }
                }
                ServiceEvent::ServiceRemoved(_, fullname) => {
                    events.push(DiscoveryEvent::PeerLost(instance_id_from_fullname(
                        &fullname,
                    )));
                }
                _ => {}
            }
        }
        Ok(events)
    }
}

impl Drop for MdnsDiscovery {
    fn drop(&mut self) {
        if let Some(name) = self.registered_fullname.lock().take() {
            let _ = self.daemon.unregister(&name);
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
    pub fn add_peer(&self, mut peer: DiscoveredPeer) -> Result<(), DiscoveryError> {
        let mut deduped = Vec::with_capacity(peer.addresses.len());
        for addr in peer.addresses {
            if !deduped.contains(&addr) {
                deduped.push(addr);
            }
        }
        peer.addresses = deduped;

        let mut peers = self.peers.lock();
        let mut queue = self.queue.lock();

        peers.insert(peer.id.as_str().to_string(), peer.clone());
        queue.push_back(DiscoveryEvent::PeerFound(peer));
        Ok(())
    }

    /// Remove a manually specified peer and enqueue a `PeerLost` event if present.
    pub fn remove_peer(&self, node_id: &NodeId) -> Result<(), DiscoveryError> {
        let mut peers = self.peers.lock();
        let mut queue = self.queue.lock();

        if peers.remove(node_id.as_str()).is_some() {
            queue.push_back(DiscoveryEvent::PeerLost(node_id.clone()));
        }
        Ok(())
    }

    /// Return all currently registered manual peers.
    pub fn list_peers(&self) -> Result<Vec<DiscoveredPeer>, DiscoveryError> {
        Ok(self.peers.lock().values().cloned().collect())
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
        Ok(self.queue.lock().drain(..).collect())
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
            addresses: Vec::new(),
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
            (OsKind::Android, Arch::Arm64),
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
        let mut peer = sample_peer(OsKind::Windows, Arch::X86_64);
        let alt: SocketAddr = "192.168.1.43:48120".parse().expect("valid socket addr");
        peer.addresses = vec![peer.addr, peer.addr, alt, alt];

        discovery.add_peer(peer.clone()).expect("add peer");
        peer.addresses = vec![peer.addr, alt];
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

    #[test]
    fn scoped_ipv6_addresses_preserve_interface_scope_and_sort_by_priority() {
        let v4_lan: ScopedIp = IpAddr::V4("192.168.5.209".parse().unwrap()).into();
        let v4_ll: ScopedIp = IpAddr::V4("169.254.1.2".parse().unwrap()).into();
        let v6_ula: ScopedIp = IpAddr::V6("fd00::42".parse().unwrap()).into();
        assert_eq!(
            addr_priority_rank(&"192.168.5.209:48120".parse().unwrap()),
            0
        );
        assert_eq!(addr_priority_rank(&"[fd00::42]:48120".parse().unwrap()), 1);
        assert_eq!(addr_priority_rank(&"169.254.1.2:48120".parse().unwrap()), 2);
        assert_eq!(
            addr_priority_rank(&SocketAddr::V6(SocketAddrV6::new(
                "fe80::1".parse().unwrap(),
                48120,
                0,
                11
            ))),
            3
        );
        let mut set = HashSet::new();
        set.insert(v4_ll);
        set.insert(v6_ula);
        set.insert(v4_lan);
        let ordered = collect_resolved_addresses(&set, 48120);
        assert_eq!(
            ordered,
            vec![
                "192.168.5.209:48120".parse().unwrap(),
                "[fd00::42]:48120".parse().unwrap(),
                "169.254.1.2:48120".parse().unwrap(),
            ]
        );
        let unscoped_ll: ScopedIp = IpAddr::V6("fe80::1".parse().unwrap()).into();
        assert_eq!(scoped_ip_to_socket_addr(&unscoped_ll, 48120), None);
        assert!(!is_usable_peer_addr(&"[fe80::1]:48120".parse().unwrap()));
        assert!(is_usable_peer_addr(&SocketAddr::V6(SocketAddrV6::new(
            "fe80::1".parse().unwrap(),
            48120,
            0,
            11
        ))));
    }

    #[test]
    fn parse_peer_socket_addr_supports_ipv4_ipv6_and_named_scopes() {
        assert_eq!(
            parse_peer_socket_addr("192.168.1.2", 48120),
            Some("192.168.1.2:48120".parse().unwrap())
        );
        assert_eq!(
            parse_peer_socket_addr("fd00::1", 48120),
            Some("[fd00::1]:48120".parse().unwrap())
        );
        assert_eq!(
            parse_peer_socket_addr("[fe80::1%11]:5555", 48120),
            Some(SocketAddr::V6(SocketAddrV6::new(
                "fe80::1".parse().unwrap(),
                5555,
                0,
                11
            )))
        );
        assert_eq!(
            parse_peer_socket_addr("fe80::1%11", 48120),
            Some(SocketAddr::V6(SocketAddrV6::new(
                "fe80::1".parse().unwrap(),
                48120,
                0,
                11
            )))
        );
        assert_eq!(parse_peer_socket_addr("fe80::1", 48120), None);
        assert_eq!(parse_peer_socket_addr("[fe80::1]:48120", 48120), None);
        assert_eq!(parse_peer_socket_addr("[fe80::1%0]:48120", 48120), None);
        assert_eq!(parse_peer_socket_addr("0.0.0.0:48120", 48120), None);
        assert_eq!(parse_peer_socket_addr("::", 48120), None);
        assert_eq!(parse_peer_socket_addr("127.0.0.1:0", 48120), None);

        if let Some(iface) = if_addrs::get_if_addrs()
            .unwrap_or_default()
            .into_iter()
            .find(|i| i.index.is_some_and(|idx| idx != 0))
        {
            let expected = SocketAddr::V6(SocketAddrV6::new(
                "fe80::2".parse().unwrap(),
                48120,
                0,
                iface.index.unwrap(),
            ));
            assert_eq!(
                parse_peer_socket_addr(&format!("[fe80::2%{}]:48120", iface.name), 48120),
                Some(expected)
            );
            assert_eq!(
                parse_peer_socket_addr(&format!("fe80::2%{}", iface.name), 48120),
                Some(expected)
            );
        }
    }
}
