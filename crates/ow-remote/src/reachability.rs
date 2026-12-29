//! Network reachability diagnostics, Windows network profile parsing, and address classification
//! (`Public`, `Private`, `Domain`).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// High-level classification of a remote host address or Windows network profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AddressClassification {
    Public,
    Private,
    Domain,
}

/// Network profile category reported by Windows (`Get-NetConnectionProfile`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkCategory {
    Public,
    Private,
    Domain,
}

impl NetworkCategory {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
            Self::Domain => "domain",
        }
    }
}

/// A connected Windows network profile (`Name`, `InterfaceAlias`, `NetworkCategory`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkProfile {
    pub name: String,
    pub interface_name: String,
    pub category: NetworkCategory,
}

/// Classification of a local machine interface address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalAddressKind {
    Lan,
    Vpn,
    Tailscale,
    Other,
}

/// A local interface IP address with its adapter name and classification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalAddress {
    pub address: String,
    pub interface_name: String,
    pub kind: LocalAddressKind,
}

/// Actionable reachability warning shown on the host's Remote Engine settings page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReachabilityNote {
    pub id: String,
    pub text: String,
    pub action_label: String,
    pub action_url: String,
}

/// Unwraps IPv4-mapped IPv6 addresses (`::ffff:a.b.c.d`) into plain `IpAddr::V4`.
#[must_use]
pub fn unwrap_v4_mapped(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        v4 => v4,
    }
}

/// Returns `true` if `ip` is in Tailscale's CGNAT IPv4 (`100.64.0.0/10`) or IPv6
/// (`fd7a:115c:a1e0::/48`) address ranges.
#[must_use]
pub fn is_tailscale_ip(ip: IpAddr) -> bool {
    match unwrap_v4_mapped(ip) {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            a == 100 && (b & 0xC0) == 64
        }
        IpAddr::V6(v6) => {
            let segs = v6.segments();
            segs[0] == 0xfd7a && segs[1] == 0x115c && segs[2] == 0xa1e0
        }
    }
}

/// Returns `true` if `ip` is RFC1918 private, IPv6 ULA (`fc00::/7`), loopback, link-local, or
/// Tailscale CGNAT/ULA.
#[must_use]
pub fn is_private_ip(ip: IpAddr) -> bool {
    match unwrap_v4_mapped(ip) {
        IpAddr::V4(v4) => is_private_v4(v4) || is_tailscale_ip(IpAddr::V4(v4)),
        IpAddr::V6(v6) => is_private_v6(v6) || is_tailscale_ip(IpAddr::V6(v6)),
    }
}

fn is_private_v4(v4: Ipv4Addr) -> bool {
    v4.is_private() || v4.is_loopback() || v4.is_link_local()
}

fn is_private_v6(v6: Ipv6Addr) -> bool {
    let seg0 = v6.segments()[0];
    let is_ula = (seg0 & 0xfe00) == 0xfc00;
    let is_link_local = (seg0 & 0xffc0) == 0xfe80;
    v6.is_loopback() || is_ula || is_link_local
}

/// Classifies an address string into [`AddressClassification::Private`],
/// [`AddressClassification::Public`], or [`AddressClassification::Domain`].
///
/// - Numeric IP addresses (with optional `[brackets]` or `:port` stripped) are classified as
///   `Private` (RFC1918, loopback, link-local, ULA, or Tailscale) or `Public`.
/// - Non-IP hostnames (e.g. `devbox.local`, `studio.tailnet.ts.net`, `example.com`) are
///   classified as `Domain`.
#[must_use]
pub fn classify_address(address: &str) -> AddressClassification {
    let trimmed = address.trim();
    let stripped = if let Some(rest) = trimmed.strip_prefix('[') {
        rest.split(']').next().unwrap_or(trimmed)
    } else if trimmed.matches(':').count() == 1 {
        trimmed.split(':').next().unwrap_or(trimmed)
    } else {
        trimmed
    };

    if let Ok(ip) = stripped.parse::<IpAddr>() {
        if is_private_ip(ip) {
            AddressClassification::Private
        } else {
            AddressClassification::Public
        }
    } else {
        AddressClassification::Domain
    }
}

/// Parses `Get-NetConnectionProfile | Select-Object Name,InterfaceAlias,NetworkCategory | ConvertTo-Json`
/// output (single object or JSON array, numeric or string `NetworkCategory`).
#[must_use]
pub fn parse_windows_profiles(text: &str) -> Vec<NetworkProfile> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let Ok(data) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let entries: Vec<&Value> = match &data {
        Value::Array(arr) => arr.iter().collect(),
        Value::Object(_) => vec![&data],
        _ => return Vec::new(),
    };

    let mut profiles = Vec::new();
    for entry in entries {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(category) = obj.get("NetworkCategory").and_then(parse_category) else {
            continue;
        };
        profiles.push(NetworkProfile {
            name: json_text_or_empty(obj.get("Name")),
            interface_name: json_text_or_empty(obj.get("InterfaceAlias")),
            category,
        });
    }
    profiles
}

fn parse_category(raw: &Value) -> Option<NetworkCategory> {
    match raw {
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "public" => Some(NetworkCategory::Public),
            "private" => Some(NetworkCategory::Private),
            "domainauthenticated" | "domain" => Some(NetworkCategory::Domain),
            _ => None,
        },
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                category_from_int(i)
            } else if let Some(f) = n.as_f64() {
                if f == 0.0 {
                    Some(NetworkCategory::Public)
                } else if f == 1.0 {
                    Some(NetworkCategory::Private)
                } else if f == 2.0 {
                    Some(NetworkCategory::Domain)
                } else {
                    None
                }
            } else {
                None
            }
        }
        Value::Bool(b) => category_from_int(if *b { 1 } else { 0 }),
        _ => None,
    }
}

fn category_from_int(v: i64) -> Option<NetworkCategory> {
    match v {
        0 => Some(NetworkCategory::Public),
        1 => Some(NetworkCategory::Private),
        2 => Some(NetworkCategory::Domain),
        _ => None,
    }
}

fn json_text_or_empty(val: Option<&Value>) -> String {
    match val {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(false)) => String::new(),
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => String::new(),
        Some(Value::Array(a)) if a.is_empty() => String::new(),
        Some(Value::Object(o)) if o.is_empty() => String::new(),
        Some(other) => other.to_string(),
    }
}

/// Returns the Windows Settings URI for a network adapter interface name.
#[must_use]
pub fn settings_page(interface_name: &str) -> &'static str {
    let lower = interface_name.to_ascii_lowercase();
    if lower.contains("wi-fi")
        || lower.contains("wifi")
        || lower.contains("wireless")
        || lower.contains("wlan")
    {
        "ms-settings:network-wifi"
    } else if lower.contains("ethernet") {
        "ms-settings:network-ethernet"
    } else {
        "ms-settings:network-status"
    }
}

/// Computes reachability diagnostic notes for a sharing host (Public network firewall warning,
/// active VPN LAN-access hint, and UDP discovery bind error).
#[must_use]
pub fn host_notes(
    lan: Option<&LocalAddress>,
    addresses: &[LocalAddress],
    profiles: Option<&[NetworkProfile]>,
    discovery_error: &str,
) -> Vec<ReachabilityNote> {
    let mut notes = Vec::new();
    let on_lan = lan.is_some_and(|addr| addr.kind == LocalAddressKind::Lan);

    if let (true, Some(lan_addr), Some(profs)) = (on_lan, lan, profiles)
        && let Some(profile) = profs
            .iter()
            .find(|p| p.interface_name == lan_addr.interface_name)
        && profile.category == NetworkCategory::Public
    {
        let network = if profile.name.is_empty() {
            "this network".to_owned()
        } else {
            format!("\"{}\"", profile.name)
        };
        notes.push(ReachabilityNote {
            id: "public_network".to_owned(),
            text: format!(
                "Windows treats {network} as a public network, which usually keeps other computers from connecting here. If they can't, make it a private network."
            ),
            action_label: "Open network settings".to_owned(),
            action_url: settings_page(&profile.interface_name).to_owned(),
        });
    }

    if on_lan
        && addresses
            .iter()
            .any(|addr| addr.kind == LocalAddressKind::Vpn)
    {
        notes.push(ReachabilityNote {
            id: "vpn".to_owned(),
            text: "A VPN is on. If other computers can't connect, allow local network (LAN) access in its settings.".to_owned(),
            action_label: String::new(),
            action_url: String::new(),
        });
    }

    if !discovery_error.is_empty() {
        notes.push(ReachabilityNote {
            id: "discovery".to_owned(),
            text: format!(
                "Other computers can't find this one by searching ({discovery_error}). They can still enter its address and pairing code."
            ),
            action_label: String::new(),
            action_url: String::new(),
        });
    }

    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_private_public_and_domain_addresses() {
        assert_eq!(
            classify_address("192.168.1.20"),
            AddressClassification::Private
        );
        assert_eq!(
            classify_address("10.0.0.5:47821"),
            AddressClassification::Private
        );
        assert_eq!(
            classify_address("127.0.0.1"),
            AddressClassification::Private
        );
        assert_eq!(
            classify_address("100.100.1.5"),
            AddressClassification::Private
        );
        assert_eq!(
            classify_address("[::1]:47821"),
            AddressClassification::Private
        );
        assert_eq!(
            classify_address("fd7a:115c:a1e0::1"),
            AddressClassification::Private
        );
        assert_eq!(classify_address("8.8.8.8"), AddressClassification::Public);
        assert_eq!(
            classify_address("203.0.113.10:47821"),
            AddressClassification::Public
        );
        assert_eq!(
            classify_address("devbox.local"),
            AddressClassification::Domain
        );
        assert_eq!(
            classify_address("studio.tailnet.ts.net:47821"),
            AddressClassification::Domain
        );
    }

    #[test]
    fn parses_windows_profiles_object_and_array() {
        let single = r#"{"Name":"HomeWiFi","InterfaceAlias":"Wi-Fi","NetworkCategory":0}"#;
        let parsed = parse_windows_profiles(single);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "HomeWiFi");
        assert_eq!(parsed[0].category, NetworkCategory::Public);

        let array = r#"[
            {"Name":"Corp","InterfaceAlias":"Ethernet","NetworkCategory":"DomainAuthenticated"},
            {"Name":"Lab","InterfaceAlias":"Ethernet 2","NetworkCategory":1},
            {"Name":"Bad","InterfaceAlias":"X","NetworkCategory":99}
        ]"#;
        let parsed_arr = parse_windows_profiles(array);
        assert_eq!(parsed_arr.len(), 2);
        assert_eq!(parsed_arr[0].category, NetworkCategory::Domain);
        assert_eq!(parsed_arr[1].category, NetworkCategory::Private);
        assert!(parse_windows_profiles("not json").is_empty());
    }

    #[test]
    fn builds_host_reachability_notes() {
        let lan = LocalAddress {
            address: "192.168.1.20".into(),
            interface_name: "Wi-Fi".into(),
            kind: LocalAddressKind::Lan,
        };
        let vpn = LocalAddress {
            address: "10.8.0.2".into(),
            interface_name: "WireGuard".into(),
            kind: LocalAddressKind::Vpn,
        };
        let profiles = vec![NetworkProfile {
            name: "CoffeeShop".into(),
            interface_name: "Wi-Fi".into(),
            category: NetworkCategory::Public,
        }];
        let notes = host_notes(
            Some(&lan),
            &[lan.clone(), vpn],
            Some(&profiles),
            "UDP port 47821 is in use",
        );
        assert_eq!(notes.len(), 3);
        assert_eq!(notes[0].id, "public_network");
        assert_eq!(notes[0].action_url, "ms-settings:network-wifi");
        assert_eq!(notes[1].id, "vpn");
        assert_eq!(notes[2].id, "discovery");
    }
}
