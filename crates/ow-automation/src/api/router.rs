//! Composed `axum` router for OpenWhisper's History REST API, Live API, and optional `/mcp` endpoint.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use crate::{DEFAULT_HISTORY_API_PORT, DEFAULT_MCP_PORT};
use axum::Router;
use axum::extract::{Request, State};
use axum::http::Method;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use ow_db::Database;

use crate::api::auth::AuthConfig;
use crate::api::control::AppControlPort;
use crate::api::errors::{ApiError, apply_security_headers};
use crate::api::history;
use crate::api::live;
use crate::hooks::event_bus::EventBus;
use crate::hooks::filters::FilterLeaseRegistry;
use crate::mcp::protocol::McpServer;

/// Loopback bind address enforced by default (`127.0.0.1`).
pub const DEFAULT_BIND_IP: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

/// Configuration for the HTTP/SSE/MCP API server.
#[derive(Debug, Clone)]
pub struct ApiConfig {
    pub bind_ip: IpAddr,
    pub port: u16,
    pub auth: AuthConfig,
    /// Mount the live desktop controls, event stream and filter leases.
    pub enable_live_api: bool,
    /// Mount `POST /mcp` JSON-RPC 2.0 Streamable HTTP endpoint.
    pub enable_mcp: bool,
    /// Keepalive `: ping` interval for `/v1/events` SSE streams (default 15 s).
    pub sse_ping_interval: Duration,
    /// When `true`, `/v1/events` closes right after flushing `retry:` + replay + gap (for unit tests).
    pub sse_close_after_replay: bool,
}

impl ApiConfig {
    /// Loopback History API config on OpenWhisper's default port `8766` (read-only history, no live API).
    #[must_use]
    pub fn history_only(auth: AuthConfig) -> Self {
        Self {
            bind_ip: DEFAULT_BIND_IP,
            port: DEFAULT_HISTORY_API_PORT,
            auth,
            enable_live_api: false,
            enable_mcp: false,
            sse_ping_interval: live::DEFAULT_SSE_PING_INTERVAL,
            sse_close_after_replay: false,
        }
    }

    /// Loopback in-app MCP + Live API config on OpenWhisper's default port `8767`.
    #[must_use]
    pub fn in_app_mcp(auth: AuthConfig, enable_live_api: bool) -> Self {
        Self {
            bind_ip: DEFAULT_BIND_IP,
            port: DEFAULT_MCP_PORT,
            auth,
            enable_live_api,
            enable_mcp: true,
            sse_ping_interval: live::DEFAULT_SSE_PING_INTERVAL,
            sse_close_after_replay: false,
        }
    }

    /// Socket address to bind (`127.0.0.1:<port>` by default).
    #[must_use]
    pub fn socket_addr(&self) -> SocketAddr {
        SocketAddr::new(self.bind_ip, self.port)
    }
}

/// Shared application state injected into the `axum` router.
pub struct ApiState {
    pub config: ApiConfig,
    pub db: Database,
    pub bus: EventBus,
    pub leases: FilterLeaseRegistry,
    pub control: Arc<dyn AppControlPort>,
    pub mcp: Option<Arc<McpServer>>,
}

/// Build the OpenWhisper HTTP/SSE/MCP `axum::Router`.
pub fn build_router(state: Arc<ApiState>) -> Router {
    let mut router = Router::new()
        .route("/v1/health", get(history::get_health))
        .route("/v1/status", get(history::get_status))
        .route("/v1/capabilities", get(history::get_capabilities))
        .route("/v1/transcriptions", get(history::list_transcriptions))
        .route("/v1/transcriptions/{id}", get(history::get_transcription))
        .route("/v1/meetings", get(history::list_meetings))
        .route("/v1/meetings/{id}", get(history::get_meeting))
        .route(
            "/v1/meetings/{id}/segments",
            get(history::list_meeting_segments),
        )
        .route(
            "/v1/meetings/{id}/segments/{segment_id}",
            get(history::get_meeting_segment),
        )
        .route(
            "/v1/meetings/{id}/insights",
            get(history::get_meeting_insights),
        )
        .route("/v1/search", get(history::search_history))
        .route("/v1/stats", get(history::get_stats))
        .route("/openapi.json", get(history::get_openapi));

    if state.config.enable_live_api {
        router = router
            .route("/v1/live/state", get(live::get_live_state))
            .route("/v1/events", get(live::stream_events))
            .route("/v1/actions", get(live::list_actions))
            .route("/v1/actions/{action_id}/run", post(live::run_action))
            .route("/v1/recording/start", post(live::start_recording))
            .route("/v1/recording/stop", post(live::stop_recording))
            .route("/v1/recording/cancel", post(live::cancel_recording))
            .route("/v1/filters", post(live::create_filter_lease))
            .route(
                "/v1/filters/{lease_id}/renew",
                post(live::renew_filter_lease),
            )
            .route("/v1/filters/{lease_id}", delete(live::delete_filter_lease))
            .route("/v1/notify", post(live::post_notify));
        router = super::app_routes::mount(router);
    }

    if state.config.enable_mcp && state.mcp.is_some() {
        router = router
            .route("/mcp", post(crate::mcp::protocol::handle_http_mcp))
            .route(
                "/v1/skills",
                get(async || axum::Json(crate::mcp::skills::http_catalog())),
            )
            .route("/v1/skills/{archive}", get(download_skill));
    }

    router
        .fallback(fallback_handler)
        .method_not_allowed_fallback(method_not_allowed_handler)
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            auth_and_security_middleware,
        ))
        .with_state(state)
}

async fn download_skill(
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Result<Response, ApiError> {
    if name != "openwhisper.zip" {
        return Err(ApiError::not_found("Skill package not found."));
    }
    let bytes = tokio::task::spawn_blocking(crate::mcp::skills::archive)
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| ApiError::unavailable("Could not create the skill package."))?;
    Ok((
        [
            (http::header::CONTENT_TYPE, "application/zip"),
            (
                http::header::CONTENT_DISPOSITION,
                "attachment; filename=\"openwhisper-skill.zip\"",
            ),
        ],
        bytes,
    )
        .into_response())
}

async fn auth_and_security_middleware(
    State(state): State<Arc<ApiState>>,
    request: Request,
    next: Next,
) -> Response {
    if let Err(err) = state.config.auth.verify_headers(request.headers()) {
        return err.into_response();
    }
    let mut response = next.run(request).await;
    apply_security_headers(response.headers_mut());
    response
}

async fn fallback_handler() -> ApiError {
    ApiError::not_found("Not Found")
}

async fn method_not_allowed_handler(request: Request) -> ApiError {
    let allow = match (request.method(), request.uri().path()) {
        (_, path) if super::app_routes::is_post(path) => "POST",
        (_, "/mcp") => "POST",
        (_, p) if p.starts_with("/v1/recording/") || p == "/v1/notify" || p.ends_with("/run") => {
            "POST"
        }
        (&Method::GET, _) => "POST",
        _ => "GET",
    };
    ApiError::method_not_allowed(allow)
}
