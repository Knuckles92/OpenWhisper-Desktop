//! Embedded `axum` HTTP + WebSocket Meeting Dashboard server (`a30`).
//!
//! Serves capability-tokenized host and guest dashboard views, live WebSocket state/transcript
//! streaming, REST archive/search/export/control routes, and enforces desktop fresh approval
//! for browser-requested external AI actions (`a30-dashboard-fresh-approval`) and local-only
//! judgments (`a30-dashboard-local-judgments`).

pub mod auth;
pub mod routes;
pub mod server;
pub mod ws;

pub use auth::{AuthRole, TokenPair, parse_query_last, parse_strict_bool, parse_strict_i64};
pub use routes::{DashboardState, build_router};
pub use server::{DashboardServer, DashboardServerConfig};
pub use ws::WsHub;
