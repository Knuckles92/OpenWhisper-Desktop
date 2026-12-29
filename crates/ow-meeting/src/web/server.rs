//! Lifecycle wrapper for the embedded `axum` Meeting Dashboard server.

use std::net::SocketAddr;
use std::sync::Arc;

use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::error::MeetingResult;
use crate::web::routes::{DashboardState, build_router};

/// Bind configuration for [`DashboardServer`].
#[derive(Debug, Clone)]
pub struct DashboardServerConfig {
    /// Bind IP address (`127.0.0.1` loopback by default; `0.0.0.0` when LAN sharing is enabled).
    pub bind_ip: String,
    /// Bind port (`0` selects an OS-assigned ephemeral port).
    pub port: u16,
}

impl Default for DashboardServerConfig {
    fn default() -> Self {
        Self {
            bind_ip: "127.0.0.1".to_owned(),
            port: 0,
        }
    }
}

/// Running embedded `axum` HTTP + WebSocket Meeting Dashboard server.
pub struct DashboardServer {
    addr: SocketAddr,
    state: Arc<DashboardState>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    join: Option<JoinHandle<()>>,
}

impl DashboardServer {
    /// Bind and start serving the Meeting Dashboard on `config.bind_ip:config.port`.
    pub async fn start(
        config: DashboardServerConfig,
        state: Arc<DashboardState>,
    ) -> MeetingResult<Self> {
        let bind_addr = format!("{}:{}", config.bind_ip, config.port);
        let listener = TcpListener::bind(&bind_addr).await?;
        let addr = listener.local_addr()?;
        let base_url = format!("http://{addr}");

        if let Ok(mut g) = state.base_url.lock() {
            *g = base_url.clone();
        }
        state.hub.set_base_url(base_url);

        let router = build_router(Arc::clone(&state));
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

        let join = tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        Ok(Self {
            addr,
            state,
            shutdown_tx: Some(shutdown_tx),
            join: Some(join),
        })
    }

    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    #[must_use]
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    #[must_use]
    pub fn host_url(&self) -> Option<String> {
        let (host, _) = self.state.engine.tokens()?;
        Some(format!("{}/m/{host}", self.base_url()))
    }

    #[must_use]
    pub fn guest_url(&self) -> Option<String> {
        let (_, guest) = self.state.engine.tokens()?;
        Some(format!("{}/m/{guest}", self.base_url()))
    }

    /// Gracefully shut down the HTTP + WS server and wait for the listener task to exit.
    pub async fn stop(mut self) {
        self.state.hub.invalidate_all_sockets();
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(join) = self.join.take() {
            let _ = join.await;
        }
    }
}

impl Drop for DashboardServer {
    fn drop(&mut self) {
        self.state.engine.forget_archive_host();
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}
