//! One local Tailscale CLI for discovery, Settings and the sharing host.
//! Only display and discovery may rely on a cached identity.
use std::net::IpAddr;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::{Mutex, Semaphore};

use crate::discovery::{
    TailscaleCli, TailscalePeerIdentity, TailscaleStatus, is_tailscale_address,
    own_tailscale_device, parse_tailscale_status, parse_tailscale_whois,
};
use crate::reachability::{is_tailscale_ip, unwrap_v4_mapped};

const STATUS_TTL: Duration = Duration::from_secs(30);

fn tailscale_path() -> Option<PathBuf> {
    let mut paths = Vec::new();
    #[cfg(windows)]
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(root) = std::env::var_os(var) {
            paths.push(PathBuf::from(root).join("Tailscale").join("tailscale.exe"));
        }
    }
    #[cfg(target_os = "macos")]
    paths.push("/Applications/Tailscale.app/Contents/MacOS/Tailscale".into());
    #[cfg(unix)]
    for base in [
        "/usr/bin",
        "/usr/local/bin",
        "/opt/homebrew/bin",
        "/snap/bin",
    ] {
        paths.push(PathBuf::from(base).join("tailscale"));
    }
    if let Some(path) = std::env::var_os("PATH") {
        paths.extend(std::env::split_paths(&path).map(|dir| {
            dir.join(if cfg!(windows) {
                "tailscale.exe"
            } else {
                "tailscale"
            })
        }));
    }
    paths.into_iter().find(|p| p.is_absolute() && p.is_file())
}

struct LocalCli;

impl LocalCli {
    async fn query(args: &[&str]) -> Result<Value, &'static str> {
        let path = tailscale_path().ok_or("not_installed")?;
        let mut cmd = tokio::process::Command::new(path);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        #[cfg(target_os = "macos")]
        cmd.env("TAILSCALE_BE_CLI", "1");
        cmd.args(args).stdin(Stdio::null()).kill_on_drop(true);
        let out = tokio::time::timeout(Duration::from_secs(4), cmd.output())
            .await
            .map_err(|_| "unavailable")?
            .map_err(|_| "unavailable")?;
        if !out.status.success() {
            return Err("unavailable");
        }
        serde_json::from_slice(&out.stdout).map_err(|_| "unavailable")
    }
}

#[async_trait::async_trait]
impl TailscaleCli for LocalCli {
    async fn status(&self) -> TailscaleStatus {
        match Self::query(&["status", "--json"]).await {
            Ok(data) => parse_tailscale_status(&data),
            Err(state) => TailscaleStatus {
                state: state.into(),
                ..Default::default()
            },
        }
    }

    async fn whois(&self, address: &str) -> Option<TailscalePeerIdentity> {
        if !is_tailscale_address(address) {
            return None;
        }
        let data = Self::query(&["whois", "--json", address]).await.ok()?;
        // A profile on its own cannot establish that the node is untagged.
        data.get("Node")?.as_object()?;
        parse_tailscale_whois(&data, address)
    }
}

pub struct Tailnet {
    cli: Arc<dyn TailscaleCli>,
    snapshot: Mutex<Option<(Instant, Arc<TailscaleStatus>)>>,
    pairing_slots: Semaphore,
}

impl Default for Tailnet {
    fn default() -> Self {
        Self::new(Arc::new(LocalCli))
    }
}

impl TailscaleStatus {
    #[must_use]
    pub fn address(&self) -> Option<&str> {
        (self.running() && is_tailscale_address(&self.self_ip)).then_some(&self.self_ip)
    }

    #[must_use]
    pub fn pairing_owner(&self) -> Option<&str> {
        self.address()?;
        (!self.owner.trim().is_empty()).then_some(&self.owner)
    }
}

impl Tailnet {
    #[must_use]
    pub fn new(cli: Arc<dyn TailscaleCli>) -> Self {
        Self {
            cli,
            snapshot: Mutex::new(None),
            pairing_slots: Semaphore::new(2),
        }
    }

    /// Coalesce simultaneous refreshes. Never wait on the UI thread.
    pub async fn status(&self, refresh: bool) -> Arc<TailscaleStatus> {
        let started = Instant::now();
        let mut cache = self.snapshot.lock().await;
        if let Some((at, current)) = cache.as_ref()
            && (*at >= started || (!refresh && at.elapsed() < STATUS_TTL))
        {
            return current.clone();
        }
        let status = Arc::new(self.cli.status().await);
        *cache = Some((Instant::now(), status.clone()));
        status
    }

    /// Paired clients learn fallback addresses even if code-free pairing is off.
    /// Never delay a speech connection waiting for the local service.
    pub(crate) fn host_addresses(self: &Arc<Self>, base: &[String]) -> Vec<String> {
        let Ok(snapshot) = self.snapshot.try_lock() else {
            return base.to_vec();
        };
        if snapshot
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() >= STATUS_TTL)
        {
            let net = self.clone();
            tokio::spawn(async move {
                net.status(false).await;
            });
        }
        let Some((_, status)) = snapshot.as_ref() else {
            return base.to_vec();
        };
        let mut result: Vec<_> = base
            .iter()
            .filter(|addr| !is_tailscale_address(addr))
            .cloned()
            .collect();
        if let Some(ip) = status.address() {
            result.push(ip.into());
        }
        result
    }

    /// Both addresses come from the accepted TCP socket. No client-provided
    /// name or IP participates in the ownership decision.
    pub(crate) async fn verify(
        &self,
        peer: IpAddr,
        local: IpAddr,
    ) -> Option<TailscalePeerIdentity> {
        let peer = unwrap_v4_mapped(peer);
        let local = unwrap_v4_mapped(local);
        if !is_tailscale_ip(peer) || !is_tailscale_ip(local) {
            return None;
        }
        let _slot = self.pairing_slots.try_acquire().ok()?;
        let current = self.status(true).await;
        let owner = current.pairing_owner()?;
        let remote = peer.to_string();
        let local_ip = local.to_string();
        if (local.is_ipv4() && current.self_ip != local_ip)
            || current.peers.iter().any(|p| p.ip == remote && !p.mine)
        {
            return None;
        }
        own_tailscale_device(&remote, &local_ip, owner, self.cli.as_ref()).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::FakeTailscaleCli;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn computer() -> FakeTailscaleCli {
        let status = parse_tailscale_status(&json!({
            "BackendState":"Running",
            "Self":{"TailscaleIPs":["100.64.0.1"],"UserID": 12, "DNSName":"studio.example.ts.net.","HostName":"local"},
            "User":{"12":{"LoginName":"me@example.test"}},
            "Peer":{"a":{"UserID":12,"TailscaleIPs":["100.64.0.2"]}}
        }));
        let identity = parse_tailscale_whois(
            &json!({
                "Node":{"ComputedName":"office"},
                "UserProfile":{"LoginName":"me@example.test"}
            }),
            "100.64.0.2",
        )
        .unwrap();
        FakeTailscaleCli {
            status,
            whois_map: [("100.64.0.2".to_owned(), identity)].into(),
        }
    }

    #[tokio::test]
    async fn host_verifies_socket_endpoints_owner_and_untagged_device() {
        let peer = "100.64.0.2".parse().unwrap();
        let local = "100.64.0.1".parse().unwrap();
        let good = computer();
        let host = Arc::new(Tailnet::new(Arc::new(good.clone())));
        assert_eq!(host.verify(peer, local).await.unwrap().name, "office");
        assert_eq!(host.status(false).await.self_name, "studio");
        assert_eq!(
            host.host_addresses(&["192.168.0.2".into(), "100.64.0.99".into()]),
            ["192.168.0.2", "100.64.0.1"]
        );
        assert!(
            host.verify(peer, "100.64.0.7".parse().unwrap())
                .await
                .is_none()
        );
        assert!(
            host.verify(peer, "127.0.0.1".parse().unwrap())
                .await
                .is_none()
        );
        assert!(
            host.verify("192.168.1.2".parse().unwrap(), local)
                .await
                .is_none()
        );
        assert!(
            host.verify("::ffff:100.64.0.2".parse().unwrap(), local)
                .await
                .is_some()
        );
        let mut blocked = vec![good; 7];
        blocked[0].status.state = "stopped".into();
        blocked[1].status.owner.clear();
        blocked[2].whois_map.values_mut().next().unwrap().owner = "other@example.test".into();
        blocked[3].whois_map.values_mut().next().unwrap().tagged = true;
        blocked[4].whois_map.clear();
        blocked[5].status.peers[0].mine = false;
        blocked[6].status.self_ip.clear();
        for cli in blocked {
            assert!(
                Tailnet::new(Arc::new(cli))
                    .verify(peer, local)
                    .await
                    .is_none()
            );
        }
    }

    struct ChangingAccount(AtomicUsize);
    #[async_trait::async_trait]
    impl TailscaleCli for ChangingAccount {
        async fn status(&self) -> TailscaleStatus {
            tokio::task::yield_now().await;
            let mut status = computer().status;
            if self.0.fetch_add(1, Ordering::SeqCst) > 0 {
                status.owner = "different@example.test".into();
            }
            status
        }

        async fn whois(&self, ip: &str) -> Option<TailscalePeerIdentity> {
            computer().whois(ip).await
        }
    }

    #[tokio::test]
    async fn coalesces_display_lookups_but_rechecks_before_pairing() {
        let cli = Arc::new(ChangingAccount(AtomicUsize::new(0)));
        let net = Tailnet::new(cli.clone());
        let (one, two) = tokio::join!(net.status(false), net.status(true));
        assert!(Arc::ptr_eq(&one, &two));
        assert_eq!(
            net.status(false).await.pairing_owner(),
            Some("me@example.test")
        );
        assert_eq!(cli.0.load(Ordering::SeqCst), 1);
        assert!(
            net.verify("100.64.0.2".parse().unwrap(), "100.64.0.1".parse().unwrap())
                .await
                .is_none()
        );
        assert_eq!(cli.0.load(Ordering::SeqCst), 2);
    }
}
