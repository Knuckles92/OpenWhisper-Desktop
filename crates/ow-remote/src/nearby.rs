//! Nearby OpenWhisper engines. Discovery never supplies a device token or starts a pairing.
use crate::tailscale::Tailnet;
use std::collections::{BTreeMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};

use crate::client::RemoteClient;
use crate::discovery::{
    LanCard, LanHost, TailscaleStatus, broadcast_targets, discover_timed, is_tailscale_address,
    sweep_addresses,
};
use crate::lan_address::{LanInterface, LanKind, local_ipv4_addresses_from};
use crate::wire::{DEFAULT_PORT, ENGINE_PATH, clean_name};

pub(crate) const SEARCH: Duration = Duration::from_millis(1200);
const PROBE: Duration = Duration::from_secs(2);
const SWEEP_CONNECT: Duration = Duration::from_millis(400);

/// Mirrors RemoteDiscoveredHost in the desktop IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct NearbyHost {
    pub id: String,
    pub name: String,
    pub address: String,
    pub via_tailscale: bool,
    pub engine_label: String,
    pub compatible: bool,
    pub latency_ms: u64,
    pub approval: bool,
    pub can_pair_without_code: bool,
}

impl NearbyHost {
    fn from_lan(h: LanHost, elapsed: Duration) -> Self {
        let engine = &h.engine;
        let label = engine
            .get("label")
            .or_else(|| engine.get("model"))
            .and_then(|s| s.as_str())
            .unwrap_or_default()
            .trim();
        let device = engine
            .get("device")
            .and_then(|s| s.as_str())
            .unwrap_or_default()
            .trim();
        let engine_label = if engine.get("available").and_then(|v| v.as_bool()) == Some(false) {
            "Sharing, no engine ready".to_owned()
        } else if label.is_empty() {
            "RustyWhisper".to_owned()
        } else if device.is_empty() {
            label.to_owned()
        } else {
            format!("{label} on {device}")
        };
        Self {
            address: format!("{}:{}", h.address, h.port),
            via_tailscale: is_tailscale_address(&h.address),
            compatible: h.compatible(),
            id: h.fingerprint.to_ascii_uppercase(),
            name: h.host_name,
            engine_label,
            latency_ms: (elapsed.as_millis() as u64).max(1),
            approval: h.approval,
            can_pair_without_code: false,
        }
    }
}

fn cards(interfaces: &[LanInterface]) -> Vec<LanCard> {
    local_ipv4_addresses_from(Some(interfaces), None, &[])
        .into_iter()
        .map(|a| LanCard {
            lan: a.kind == LanKind::Lan,
            is_private: a.is_private(),
            address: a.address,
            prefix: a.prefix,
        })
        .collect()
}

/// The same local OpenWhisper broadcasts used by Nearby, without a sweep or probes.
#[must_use]
pub fn pairing_targets(interfaces: &[LanInterface]) -> Vec<SocketAddr> {
    discovery_targets(&cards(interfaces))
}

fn discovery_targets(cards: &[LanCard]) -> Vec<SocketAddr> {
    // Discovery is always on UDP 47821. A host on a custom TCP port
    // announces its actual listening port in the reply.
    broadcast_targets(cards)
        .into_iter()
        .filter_map(|ip| ip.parse::<Ipv4Addr>().ok())
        .chain([Ipv4Addr::LOCALHOST])
        .map(|ip| SocketAddr::from((ip, DEFAULT_PORT)))
        .collect()
}

/// The only direct request is OpenWhisper's public WebSocket probe. Non-engine
/// services, timeouts and offline peers never appear as pairing candidates.
async fn probe(address: &str, port: u16, tcp_timeout: Duration) -> Option<(NearbyHost, bool)> {
    let client = RemoteClient::default().with_timeout(PROBE);
    let start = Instant::now();
    let reply = tokio::time::timeout(
        PROBE,
        client.probe_path_with_tcp_timeout(address, port, ENGINE_PATH, tcp_timeout),
    )
    .await
    .ok()?
    .ok()?;
    let host_name = clean_name(&reply.host_name);
    let host = LanHost {
        address: address.to_owned(),
        port,
        host_name: if host_name.is_empty() {
            address.to_owned()
        } else {
            host_name
        },
        fingerprint: reply.fingerprint,
        engine: reply.engine,
        protocol: reply.protocol.into(),
        approval: reply.approval,
    };
    Some((
        NearbyHost::from_lan(host, start.elapsed()),
        reply.tailscale_pairing,
    ))
}

fn desktop_peers(status: &TailscaleStatus) -> Vec<crate::discovery::TailscalePeer> {
    if !status.running() {
        return vec![];
    }
    status
        .peers
        .iter()
        .filter(|peer| {
            peer.online
                && peer.is_desktop()
                && peer.ip != status.self_ip
                && is_tailscale_address(&peer.ip)
        })
        .cloned()
        .collect()
}

/// A discovered Tailscale route alone is insufficient for automatic pairing.
/// Recheck ownership and the host's opt-in at the moment Connect is pressed.
pub async fn trusted_host(net: &Tailnet, address: &str, port: u16) -> Option<String> {
    if !is_tailscale_address(address) {
        return None;
    }
    let status = net.status(true).await;
    if !desktop_peers(&status)
        .iter()
        .any(|peer| peer.ip == address && peer.mine)
    {
        return None;
    }
    let (host, accepts) = probe(address, port, PROBE).await?;
    (host.compatible && accepts).then_some(host.id)
}

async fn tailnet(net: &Tailnet) -> Vec<NearbyHost> {
    let status = net.status(true).await;
    stream::iter(desktop_peers(&status))
        .map(|peer| async move {
            let (mut host, trust) = probe(&peer.ip, DEFAULT_PORT, PROBE).await?;
            let name = clean_name(&peer.name);
            if !name.is_empty() {
                host.name = name;
            }
            host.can_pair_without_code = trust && peer.mine && host.compatible;
            Some(host)
        })
        .buffer_unordered(12)
        .filter_map(async |host| host)
        .collect()
        .await
}

async fn local(cards: &[LanCard], sweep: bool) -> Vec<NearbyHost> {
    let mut hosts: Vec<_> = discover_timed(&discovery_targets(cards), SEARCH, None)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!("RustyWhisper LAN discovery failed: {e}");
            vec![]
        })
        .into_iter()
        .map(|(h, elapsed)| NearbyHost::from_lan(h, elapsed))
        .collect();
    if sweep {
        // The user explicitly requested a direct search on private LANs where
        // broadcasts are filtered. Limit it to OpenWhisper on the default port.
        let mut skip: HashSet<String> = cards.iter().map(|c| c.address.clone()).collect();
        skip.extend(
            hosts
                .iter()
                .filter_map(|h| h.address.split_once(':').map(|(ip, _)| ip.to_owned())),
        );
        let extra = stream::iter(
            sweep_addresses(cards)
                .into_iter()
                .filter(|ip| !skip.contains(ip)),
        )
        .map(|ip| async move {
            probe(&ip, DEFAULT_PORT, SWEEP_CONNECT)
                .await
                .map(|(host, _)| host)
        })
        .buffer_unordered(32)
        .filter_map(async |host| host)
        .collect::<Vec<_>>()
        .await;
        hosts.extend(extra);
    }
    hosts
}

fn merge(local: Vec<NearbyHost>, tailnet: Vec<NearbyHost>, own: Option<&str>) -> Vec<NearbyHost> {
    let mut by_id = BTreeMap::new();
    for host in local {
        by_id.entry(host.id.clone()).or_insert(host);
    }
    for mut peer in tailnet {
        if let Some(mut lan) = by_id.remove(&peer.id) {
            if peer.can_pair_without_code {
                peer.approval |= lan.approval;
            } else {
                lan.name = peer.name;
                lan.approval |= peer.approval;
                peer = lan;
            }
        }
        by_id.insert(peer.id.clone(), peer);
    }
    let mut hosts: Vec<_> = by_id
        .into_values()
        .filter(|h| !own.is_some_and(|fp| h.id.eq_ignore_ascii_case(fp)))
        .collect();
    hosts.sort_by_cached_key(|h| h.name.to_lowercase());
    hosts
}

/// Search both routes concurrently so an unavailable network cannot hide
/// working engines reachable through the other one.
pub async fn scan(
    net: &Tailnet,
    interfaces: &[LanInterface],
    sweep: bool,
    own: Option<&str>,
) -> Vec<NearbyHost> {
    let cards = cards(interfaces);
    let (lan, peers) = tokio::join!(local(&cards, sweep), tailnet(net));
    merge(lan, peers, own)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::{DiscoveryHostInfo, encode_reply, parse_query, parse_tailscale_status};
    use serde_json::json;

    #[test]
    fn private_interfaces_get_directed_broadcasts_and_the_default_port() {
        let interfaces = [
            ("Ethernet", "10.13.2.19", 23),
            ("Wi-Fi", "192.168.0.8", 24),
            ("vEthernet", "172.20.0.1", 16),
            ("Tailscale", "100.64.0.9", 32),
        ]
        .map(|(name, address, prefix)| LanInterface {
            name: name.into(),
            address: address.into(),
            prefix,
            ..Default::default()
        });
        let targets = discovery_targets(&cards(&interfaces));
        assert_eq!(targets.len(), 4);
        for ip in [
            "10.13.3.255",
            "192.168.0.255",
            "255.255.255.255",
            "127.0.0.1",
        ] {
            assert!(targets.contains(&format!("{ip}:47821").parse().unwrap()));
        }
    }

    #[test]
    fn merges_lan_and_tailnet_by_certificate_and_excludes_self() {
        let make = |id: &str, address: &str| {
            NearbyHost::from_lan(
                LanHost {
                    host_name: address.into(),
                    fingerprint: id.into(),
                    protocol: 1,
                    port: 47822,
                    approval: true,
                    address: address.into(),
                    engine: json!({"label":"Parakeet","device":"CUDA"}),
                },
                Duration::from_millis(3),
            )
        };
        let own = make("aa", "10.0.0.2");
        let lan = make("bb", "10.0.0.3");
        let mut tail = make("BB", "100.64.1.2");
        tail.name = "Office".into();
        let found = merge(vec![own, lan.clone()], vec![tail.clone()], Some("Aa"));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].address, "10.0.0.3:47822");
        assert_eq!(found[0].engine_label, "Parakeet on CUDA");
        assert_eq!(found[0].name, "Office");
        tail.can_pair_without_code = true;
        let found = merge(vec![lan], vec![tail], None);
        assert_eq!(found.len(), 1);
        assert!(found[0].via_tailscale);
        assert_eq!(found[0].address, "100.64.1.2:47822");
    }

    #[test]
    fn only_online_desktop_peers_are_queried() {
        let status = parse_tailscale_status(&json!({
            "BackendState": "Running", "Self":{"TailscaleIPs":["100.64.0.1"]},
            "Peer": {
                "laptop": {"Online":true, "OS":"windows", "TailscaleIPs":["100.64.0.2"]},
                "off": {"Online":false, "OS":"macOS", "TailscaleIPs":["100.64.0.3"]},
                "phone": {"Online":true, "OS":"android", "TailscaleIPs":["100.64.0.4"]},
                "other": {"Online":true, "OS":"linux", "TailscaleIPs":["10.0.0.1"]}
            }
        }));
        let peers = desktop_peers(&status);
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].ip, "100.64.0.2");
    }

    #[tokio::test]
    async fn direct_scan_allows_slow_tls_after_a_prompt_tcp_connection() {
        use crate::tls::{HostIdentity, accept_tls_ws};
        use crate::wire::PROTOCOL_VERSION;
        use futures_util::SinkExt;
        use tokio_tungstenite::tungstenite::Message;

        let identity = HostIdentity::generate("OpenWhisper", "Studio").unwrap();
        let acceptor = identity.tls_acceptor().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let responder = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            // Emulate a busy Python host after it has received the ClientHello.
            assert_eq!(tcp.peek(&mut [0]).await.unwrap(), 1);
            tokio::time::sleep(SWEEP_CONNECT + Duration::from_millis(150)).await;
            let mut ws = accept_tls_ws(&acceptor, tcp, PROBE).await.unwrap();
            let request = ws.next().await.unwrap().unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(request.to_text().unwrap()).unwrap(),
                json!({"type":"probe","protocol":PROTOCOL_VERSION})
            );
            let reply = json!({
                "type":"probe","protocol":PROTOCOL_VERSION,"host":{"name":"Studio"},
                "engine":{"available":true,"label":"Parakeet","device":"CUDA"}
            });
            ws.send(Message::Text(reply.to_string().into()))
                .await
                .unwrap();
            let _ = tokio::time::timeout(PROBE, ws.next()).await;
        });
        let (host, _) = probe("127.0.0.1", port, SWEEP_CONNECT).await.unwrap();
        responder.await.unwrap();
        assert_eq!(host.id, identity.fingerprint);
        assert_eq!(host.name, "Studio");
        assert_eq!(host.engine_label, "Parakeet on CUDA");
        assert!(host.compatible);
    }

    #[tokio::test]
    async fn retries_missed_datagrams_without_changing_nonce_or_reply_socket() {
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let target = socket.local_addr().unwrap();
        let responder = tokio::spawn(async move {
            let mut buf = [0u8; 512];
            let mut first = None;
            for attempt in 1..=3 {
                let (n, source) = socket.recv_from(&mut buf).await.unwrap();
                let nonce = parse_query(&buf[..n]).unwrap();
                assert_eq!(
                    *first.get_or_insert((nonce.clone(), source)),
                    (nonce.clone(), source)
                );
                if attempt == 3 {
                    let reply = encode_reply(
                        &nonce,
                        &DiscoveryHostInfo {
                            name: "Desktop".into(),
                            port: 48230,
                            fingerprint: "ab".repeat(32),
                            approval: true,
                            engine: json!({"available": true}),
                        },
                    )
                    .unwrap();
                    socket.send_to(&reply, source).await.unwrap();
                }
            }
        });
        let hosts = discover_timed(&[target], SEARCH, Some(&"ab".repeat(32)))
            .await
            .unwrap();
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].0.port, 48230);
        responder.await.unwrap();
    }
}
