//! LAN IPv4 address discovery, interface classification, and ranking.
//!
//! Pure Rust port of OpenWhisper's `services/lan_address.py` (`A17-53`, `A30-02`).

use std::collections::HashSet;
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

/// Classification of a local IPv4 interface address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LanKind {
    Lan,
    Vpn,
    Tailscale,
    Virtual,
}

impl LanKind {
    /// Ranking priority: `Lan < Vpn < Tailscale < Virtual`.
    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Self::Lan => 0,
            Self::Vpn => 1,
            Self::Tailscale => 2,
            Self::Virtual => 3,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lan => "lan",
            Self::Vpn => "vpn",
            Self::Tailscale => "tailscale",
            Self::Virtual => "virtual",
        }
    }
}

/// Raw network interface metadata fed into [`classify_interface`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LanInterface {
    pub name: String,
    pub address: String,
    pub prefix: u8,
    pub point_to_point: bool,
    pub description: String,
    pub if_type: Option<u32>,
}

/// Classified local IPv4 address returned by [`classify_interface`] and
/// [`local_ipv4_addresses_from`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanLocalAddress {
    pub address: String,
    pub interface: String,
    pub kind: LanKind,
    pub prefix: u8,
    pub physical: bool,
}

impl LanLocalAddress {
    /// Returns `true` when `address` is an RFC 1918 private IPv4 address (`10/8`, `172.16/12`,
    /// `192.168/16`).
    #[must_use]
    pub fn is_private(&self) -> bool {
        self.address
            .parse::<Ipv4Addr>()
            .is_ok_and(|ip| ip.is_private())
    }
}

/// Returns `true` when `address` is a strict, usable IPv4 address (not loopback, link-local/APIPA,
/// unspecified, multicast, broadcast, or reserved `240.0.0.0/4`).
#[must_use]
pub fn is_usable_ipv4(address: &str) -> bool {
    if address.is_empty() || address.chars().any(char::is_whitespace) {
        return false;
    }
    let Ok(ip) = address.parse::<Ipv4Addr>() else {
        return false;
    };
    let [a, ..] = ip.octets();
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || a >= 240)
}

/// Computes the CIDR prefix length of a 4-byte IPv4 subnet mask.
///
/// Returns `0` for `0.0.0.0` or any non-contiguous mask (such as `[255, 0, 255, 0]`).
#[must_use]
pub fn prefix_length(mask: &[u8; 4]) -> u8 {
    let bits = u32::from_be_bytes(*mask);
    if bits == 0 {
        return 0;
    }
    let inv = !bits;
    // A valid contiguous netmask has an inverted value of the form 2^k - 1.
    if inv.wrapping_add(1) & inv != 0 {
        return 0;
    }
    bits.count_ones() as u8
}

fn is_cgnat_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (b & 0xC0) == 64
}

fn is_virtual_interface(name_lower: &str, desc_lower: &str) -> bool {
    const NAME_PREFIXES: &[&str] = &[
        "docker",
        "br-",
        "veth",
        "virbr",
        "vmnet",
        "vboxnet",
        "vethernet",
        "bridge",
        "awdl",
        "llw",
        "lo",
    ];
    if NAME_PREFIXES
        .iter()
        .any(|prefix| name_lower.starts_with(prefix))
    {
        return true;
    }
    if name_lower == "bluetooth" || name_lower.starts_with("bluetooth") {
        return true;
    }
    const DESC_SUBSTRINGS: &[&str] = &[
        "hyper-v",
        "virtualbox",
        "vmware",
        "docker",
        "wsl",
        "loopback",
        "bluetooth",
        "npcap",
    ];
    DESC_SUBSTRINGS
        .iter()
        .any(|needle| desc_lower.contains(needle))
}

fn is_vpn_interface(iface: &LanInterface, name_lower: &str, desc_lower: &str) -> bool {
    if matches!(iface.if_type, Some(23 | 53 | 131)) {
        return true;
    }
    if iface.point_to_point || iface.prefix == 32 {
        return true;
    }
    const NAME_PREFIXES: &[&str] = &[
        "tun", "tap", "wg", "utun", "ppp", "proton", "mullvad", "nord", "zt", "vpn", "openvpn",
    ];
    if NAME_PREFIXES
        .iter()
        .any(|prefix| name_lower.starts_with(prefix))
    {
        return true;
    }
    const DESC_SUBSTRINGS: &[&str] = &[
        "wireguard",
        "openvpn",
        "tap-windows",
        "tap adapter",
        "wintun",
        "vpn",
        "tunnel",
        "zerotier",
        "wan miniport",
        "teredo",
    ];
    DESC_SUBSTRINGS
        .iter()
        .any(|needle| desc_lower.contains(needle))
}

/// Classifies a single network interface record into a [`LanLocalAddress`], or returns `None` if
/// its address is not a usable IPv4 address.
#[must_use]
pub fn classify_interface(iface: &LanInterface) -> Option<LanLocalAddress> {
    if !is_usable_ipv4(&iface.address) {
        return None;
    }
    let ip: Ipv4Addr = iface.address.parse().ok()?;
    let name_lower = iface.name.to_ascii_lowercase();
    let desc_lower = iface.description.to_ascii_lowercase();

    let kind = if name_lower.contains("tailscale")
        || desc_lower.contains("tailscale")
        || is_cgnat_v4(ip)
    {
        LanKind::Tailscale
    } else if is_virtual_interface(&name_lower, &desc_lower) {
        LanKind::Virtual
    } else if is_vpn_interface(iface, &name_lower, &desc_lower) {
        LanKind::Vpn
    } else {
        LanKind::Lan
    };

    let physical = kind == LanKind::Lan && matches!(iface.if_type, Some(6 | 71));

    Some(LanLocalAddress {
        address: iface.address.clone(),
        interface: iface.name.clone(),
        kind,
        prefix: iface.prefix,
        physical,
    })
}

/// Ranks local IPv4 addresses from injected interface, default-route, and hostname probes.
///
/// Mirrors `services/lan_address.py:local_ipv4_addresses`:
/// - When `interfaces` is `Some(list)` and yields at least one usable address, hostname addresses
///   are never consulted; a usable `route_address` missing from the list is appended.
/// - When `interfaces` is `None` or yields no usable addresses, falls back to `route_address` and
///   then `hostname_addresses`.
/// - Sorted stably by `(kind.rank(), !is_private(), address != route_address, !physical)`.
#[must_use]
pub fn local_ipv4_addresses_from(
    interfaces: Option<&[LanInterface]>,
    route_address: Option<&str>,
    hostname_addresses: &[&str],
) -> Vec<LanLocalAddress> {
    let mut entries: Vec<LanLocalAddress> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    if let Some(ifaces) = interfaces {
        for iface in ifaces {
            if let Some(classified) = classify_interface(iface)
                && seen.insert(classified.address.clone())
            {
                entries.push(classified);
            }
        }
    }

    let had_listed = !entries.is_empty();

    if let Some(route) = route_address
        && is_usable_ipv4(route)
        && seen.insert(route.to_owned())
    {
        let probe = LanInterface {
            address: route.to_owned(),
            ..LanInterface::default()
        };
        if let Some(classified) = classify_interface(&probe) {
            entries.push(classified);
        }
    }

    if !had_listed {
        for &host_addr in hostname_addresses {
            if is_usable_ipv4(host_addr) && seen.insert(host_addr.to_owned()) {
                let probe = LanInterface {
                    address: host_addr.to_owned(),
                    ..LanInterface::default()
                };
                if let Some(classified) = classify_interface(&probe) {
                    entries.push(classified);
                }
            }
        }
    }

    entries.sort_by_key(|entry| {
        (
            entry.kind.rank(),
            !entry.is_private(),
            route_address != Some(entry.address.as_str()),
            !entry.physical,
        )
    });

    entries
}

/// Returns the best usable LAN or VPN local address (never a Docker/VM bridge or Tailscale
/// tunnel), or `None` if no LAN/VPN address exists.
#[must_use]
pub fn best_lan_address_from(
    interfaces: Option<&[LanInterface]>,
    route_address: Option<&str>,
    hostname_addresses: &[&str],
) -> Option<LanLocalAddress> {
    local_ipv4_addresses_from(interfaces, route_address, hostname_addresses)
        .into_iter()
        .find(|entry| matches!(entry.kind, LanKind::Lan | LanKind::Vpn))
}

/// Convenience wrapper returning only the IPv4 address string from [`best_lan_address_from`].
#[must_use]
pub fn discover_lan_ipv4_from(
    interfaces: Option<&[LanInterface]>,
    route_address: Option<&str>,
    hostname_addresses: &[&str],
) -> Option<String> {
    best_lan_address_from(interfaces, route_address, hostname_addresses).map(|entry| entry.address)
}

/// Addresses for paired peers, primary LAN first. A VPN or virtual adapter
/// can own the default route without being reachable from the home network.
#[must_use]
pub fn host_addresses_from(interfaces: &[LanInterface], routes: &[String]) -> Vec<String> {
    let is_tailnet = |s: &&String| crate::discovery::is_tailscale_address(s);
    let route = routes.iter().find(|s| !is_tailnet(s)).map(String::as_str);
    let lan = best_lan_address_from(Some(interfaces), route, &[])
        .filter(|a| a.kind == LanKind::Lan)
        .map(|a| a.address);
    lan.into_iter()
        .chain(routes.iter().find(is_tailnet).cloned())
        .collect()
}

/// This computer's own addresses: the one on its local network, then its Tailscale one.
///
/// Asks the system which address it would use to reach each kind of network. Nothing is sent.
#[must_use]
pub fn own_addresses() -> Vec<String> {
    // A private address no router has, and Tailscale's own DNS address.
    let mut found = Vec::new();
    for (target, tailscale) in [("192.168.255.254:9", false), ("100.100.100.100:9", true)] {
        let address = std::net::UdpSocket::bind("0.0.0.0:0")
            .and_then(|socket| {
                socket.connect(target)?;
                socket.local_addr()
            })
            .map(|local| local.ip().to_string());
        if let Ok(address) = address
            && is_usable_ipv4(&address)
            && crate::discovery::is_tailscale_address(&address) == tailscale
            && !found.contains(&address)
        {
            found.push(address);
        }
    }
    found
}
