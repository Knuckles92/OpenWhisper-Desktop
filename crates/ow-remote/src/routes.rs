//! Follow a paired OpenWhisper host across address and port changes (A17-21/40).
//! Discovery only suggests a destination. This layer never receives a bearer token.
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use ow_core::settings::AppSettings;
use serde_json::{Value, json};

use crate::pairing::{load_client_pairing, remember_host_addresses_for_pairing};
use crate::tls::{CertPinMode, ConnectedClientWs, connect_tls_ws};
use crate::{ClientPairing, RemoteConnectOptions, RemoteError, discover_hosts, wire::ENGINE_PATH};

const REDISCOVER_INTERVAL: Duration = Duration::from_secs(30);

type SaveSettings = dyn Fn(&AppSettings) -> std::io::Result<()> + Send + Sync;

/// One instance per desktop profile, shared by the speech, meeting, AI and record clients.
pub struct HostRoutes {
    settings: Arc<RwLock<AppSettings>>,
    save: Box<SaveSettings>,
    targets: Box<dyn Fn() -> Vec<SocketAddr> + Send + Sync>,
    last_good: Mutex<Option<(String, String)>>,
    searched_at: Mutex<HashMap<String, Instant>>,
}

impl std::fmt::Debug for HostRoutes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostRoutes").finish_non_exhaustive()
    }
}

fn saved(settings: &AppSettings) -> Option<ClientPairing> {
    load_client_pairing(&json!({"remote_engine_client": settings.remote.remote_engine_client}))
}

impl HostRoutes {
    #[must_use]
    pub fn new(
        settings: Arc<RwLock<AppSettings>>,
        save: impl Fn(&AppSettings) -> std::io::Result<()> + Send + Sync + 'static,
        targets: impl Fn() -> Vec<SocketAddr> + Send + Sync + 'static,
    ) -> Self {
        Self {
            settings,
            save: Box::new(save),
            targets: Box::new(targets),
            last_good: Mutex::default(),
            searched_at: Mutex::default(),
        }
    }

    fn current(&self, original: &ClientPairing) -> Result<ClientPairing, RemoteError> {
        let settings = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        saved(&settings)
            .filter(|p| p.same_pairing(original))
            .ok_or_else(|| {
                RemoteError::InvalidInput("The paired computer changed. Try again.".into())
            })
    }

    fn prefer_last_good(&self, pairing: &ClientPairing, hosts: &mut [String]) {
        let last = self
            .last_good
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((fp, host)) = last.as_ref()
            && fp.eq_ignore_ascii_case(&pairing.fingerprint)
            && let Some(i) = hosts.iter().position(|h| h == host)
        {
            hosts[..=i].rotate_right(1);
        }
    }

    fn start_search(&self, fingerprint: &str, now: Instant) -> bool {
        let mut searches = self
            .searched_at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        searches.retain(|_, last| now.saturating_duration_since(*last) < REDISCOVER_INTERVAL);
        if fingerprint.is_empty() || searches.contains_key(&fingerprint.to_ascii_uppercase()) {
            return false;
        }
        searches.insert(fingerprint.to_ascii_uppercase(), now);
        true
    }

    async fn rediscover(
        self: &Arc<Self>,
        pairing: &ClientPairing,
        tried: &[String],
    ) -> Option<(String, u16)> {
        let fp = &pairing.fingerprint;
        if !self.start_search(fp, Instant::now()) {
            return None;
        }
        let routes = self.clone();
        let targets = tokio::task::spawn_blocking(move || (routes.targets)())
            .await
            .ok()?;
        if targets.is_empty() {
            return None;
        }
        // A search also returns replies from *other* hosts that answered first.
        let found = discover_hosts(&targets, crate::nearby::SEARCH, Some(fp))
            .await
            .ok()?
            .into_iter()
            .find(|h| h.fingerprint.eq_ignore_ascii_case(fp))?;
        if found.port == pairing.port && tried.contains(&found.address) {
            return None;
        }
        Some((found.address, found.port))
    }

    fn store(&self, before: &ClientPairing, updated: &ClientPairing) {
        let mut settings = self
            .settings
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(latest) = saved(&settings) else {
            return;
        };
        // A later connection, re-pair or forget wins. A concurrent local rename
        // is independent, so patch only route fields on the latest settings.
        if !before.same_pairing(&latest)
            || before.host != latest.host
            || before.port != latest.port
            || before.alternates != latest.alternates
        {
            return;
        }
        let Some(raw) = settings.remote.remote_engine_client.as_mut() else {
            return;
        };
        raw.insert("host".into(), json!(updated.host));
        raw.insert("port".into(), json!(updated.port));
        raw.insert("alternates".into(), json!(updated.alternates));
        if raw.contains_key("address") {
            raw.insert("address".into(), json!(updated.address()));
        }
        if raw.contains_key("via_tailscale") {
            raw.insert("via_tailscale".into(), json!(updated.over_tailscale()));
        }
        if let Err(e) = (self.save)(&settings) {
            // Keep the live connection and in-memory route. Never log the profile.
            tracing::warn!("Could not save remote host addresses ({:?})", e.kind());
        }
    }
}

pub(crate) struct PairedRoute {
    pub before: ClientPairing,
    pub host: String,
    pub port: u16,
}

impl PairedRoute {
    /// Only a successful authenticated `ready` can change the saved addresses.
    pub async fn arrived(self, options: &RemoteConnectOptions, ready: &Value) {
        let Some(routes) = &options.routes else {
            return;
        };
        *routes
            .last_good
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((self.before.fingerprint.clone(), self.host.clone()));
        let Some(addresses) = ready["host"]["addresses"].as_array() else {
            return;
        };
        // A host advertises interface addresses. Never turn malformed metadata
        // into DNS queries or allow a reply to cause unlimited connection attempts.
        let listed: Vec<_> = addresses
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| s.parse::<IpAddr>().is_ok())
            .take(32)
            .map(str::to_owned)
            .collect();
        if let Some((updated, true)) = remember_host_addresses_for_pairing(
            Some(&self.before),
            &self.before.fingerprint,
            &self.host,
            self.port,
            &listed,
        ) {
            let routes = routes.clone();
            let _ = tokio::task::spawn_blocking(move || routes.store(&self.before, &updated)).await;
        }
    }
}

impl RemoteConnectOptions {
    /// Resolve and pin a socket before any authenticated handshake. Never
    /// retry a rejection, busy reply or failed request against another address.
    pub(crate) async fn open_paired(
        &self,
        original: &ClientPairing,
    ) -> Result<(ConnectedClientWs, PairedRoute), RemoteError> {
        let pairing = match &self.routes {
            Some(routes) => routes.current(original)?,
            None => original.clone(),
        };
        let mut hosts = pairing.candidate_addresses();
        if let Some(routes) = &self.routes {
            routes.prefer_last_good(&pairing, &mut hosts);
        }
        let open = async |host: &str, port, timeout| {
            let socket = connect_tls_ws(
                host,
                port,
                ENGINE_PATH,
                CertPinMode::Pinned(pairing.fingerprint.clone()),
                timeout,
                &self.product_name,
            )
            .await?;
            if let Some(routes) = &self.routes {
                routes.current(&pairing)?;
            }
            Ok((
                socket,
                PairedRoute {
                    before: pairing.clone(),
                    host: host.to_owned(),
                    port,
                },
            ))
        };
        let mut primary_error = None;
        for (i, host) in hosts.iter().enumerate() {
            let timeout = if i + 1 == hosts.len() {
                self.connect_timeout
            } else {
                self.connect_timeout.min(Duration::from_millis(2500))
            };
            match open(host, pairing.port, timeout).await {
                Ok(connected) => return Ok(connected),
                Err(err @ RemoteError::InvalidInput(_)) => return Err(err),
                Err(err) if host == &pairing.host || primary_error.is_none() => {
                    primary_error = Some(err)
                }
                Err(_) => {}
            }
        }
        if let Some(routes) = &self.routes
            && let Some((host, port)) = routes.rediscover(&pairing, &hosts).await
            && let Ok(connected) = open(&host, port, self.connect_timeout).await
        {
            return Ok(connected);
        }
        Err(primary_error.unwrap_or_else(|| {
            RemoteError::InvalidInput("No host address configured in pairing.".into())
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn setup() -> (Arc<HostRoutes>, ClientPairing, Arc<AtomicUsize>) {
        let mut settings = AppSettings::default();
        settings.remote.remote_engine_client = Some(
            serde_json::from_value(json!({
                "host": "studio.local", "port": 4000, "fingerprint": "ab".repeat(32),
                "device_id": "a", "host_name": "Studio", "paired_at": "today",
                "alternates": ["192.0.2.4", "100.64.0.5"], "via_tailscale": false,
                "address": "studio.local:4000", "extension": "preserve"
            }))
            .unwrap(),
        );
        let pairing = saved(&settings).unwrap();
        let writes = Arc::new(AtomicUsize::default());
        let count = writes.clone();
        let routes = HostRoutes::new(
            Arc::new(RwLock::new(settings)),
            move |_| {
                count.fetch_add(1, Ordering::Relaxed);
                Ok(())
            },
            Vec::new,
        );
        (Arc::new(routes), pairing, writes)
    }

    #[test]
    fn rediscovery_cooldown_is_per_profile_and_certificate() {
        let (routes, pairing, _) = setup();
        let now = Instant::now();
        let fp = pairing.fingerprint;
        assert!(!routes.start_search("", now));
        assert!(routes.start_search(&fp, now));
        assert!(!routes.start_search(&fp.to_ascii_uppercase(), now + Duration::from_secs(29)));
        assert!(routes.start_search(&"cd".repeat(32), now));
        assert!(setup().0.start_search(&fp, now));
        assert!(routes.start_search(&fp, now + Duration::from_secs(30)));
    }

    #[tokio::test]
    async fn prefer_only_a_known_route_and_leave_older_hosts_settings_alone() {
        let (routes, pairing, writes) = setup();
        let options = RemoteConnectOptions {
            routes: Some(routes.clone()),
            ..Default::default()
        };
        let arrived = || PairedRoute {
            before: pairing.clone(),
            host: "100.64.0.5".into(),
            port: 4000,
        };
        arrived().arrived(&options, &json!({"host": {}})).await;
        let mut candidates = pairing.candidate_addresses();
        routes.prefer_last_good(&pairing, &mut candidates);
        assert_eq!(candidates, ["100.64.0.5", "studio.local", "192.0.2.4"]);
        let mut other = pairing.clone();
        other.fingerprint = "ef".repeat(32);
        let mut candidates = other.candidate_addresses();
        routes.prefer_last_good(&other, &mut candidates);
        assert_eq!(candidates, other.candidate_addresses());
        candidates.pop();
        routes.prefer_last_good(&pairing, &mut candidates);
        assert_eq!(candidates, ["studio.local", "192.0.2.4"]);
        arrived()
            .arrived(
                &options,
                &json!({"host":{"addresses":["192.0.2.4", "100.64.0.5"]}}),
            )
            .await;
        assert_eq!(writes.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn route_learning_merges_renames_and_rejects_stale_writes() {
        let (routes, pairing, writes) = setup();
        let options = RemoteConnectOptions {
            routes: Some(routes.clone()),
            ..Default::default()
        };
        let arrived = |port| PairedRoute {
            before: pairing.clone(),
            host: "192.0.2.6".into(),
            port,
        };
        let ready = json!({"host":{"addresses":[null, 0, "invalid", "192.0.2.6", "192.0.2.6"]}});
        let edit = |field: &str, value| {
            routes
                .settings
                .write()
                .unwrap()
                .remote
                .remote_engine_client
                .as_mut()
                .unwrap()
                .insert(field.into(), value);
        };
        edit("host_name", json!("Writing desk"));
        arrived(4500).arrived(&options, &ready).await;
        let updated = routes.current(&pairing).unwrap();
        assert_eq!(updated.host_name, "Writing desk");
        assert_eq!(updated.host, "studio.local");
        assert_eq!(updated.port, 4500);
        assert_eq!(updated.alternates, ["192.0.2.6", "100.64.0.5"]);
        let raw = routes
            .settings
            .read()
            .unwrap()
            .remote
            .remote_engine_client
            .clone()
            .unwrap();
        assert_eq!(raw["address"], "studio.local:4500");
        assert_eq!(raw["extension"], "preserve");
        assert_eq!(raw["via_tailscale"], false);
        arrived(4001).arrived(&options, &ready).await;
        assert_eq!(routes.current(&pairing).unwrap().port, 4500);

        edit("device_id", json!("new"));
        assert!(routes.current(&pairing).is_err());
        routes.store(&updated, &pairing);
        assert_eq!(saved(&routes.settings.read().unwrap()).unwrap().port, 4500);
        routes.settings.write().unwrap().remote.remote_engine_client = None;
        arrived(4002).arrived(&options, &ready).await;
        assert!(
            routes
                .settings
                .read()
                .unwrap()
                .remote
                .remote_engine_client
                .is_none()
        );
        assert_eq!(writes.load(Ordering::Relaxed), 1);
    }
}
