//! OpenWhisper History REST API & Live API (`axum` HTTP + SSE).

mod app_routes;
pub mod auth;
pub mod control;
pub mod errors;
pub mod history;
pub(crate) mod insights;
pub mod live;
pub(crate) mod origin;
pub mod router;

pub use auth::{
    AuthConfig, CHANNEL_CLIENT_NAME, CLIENT_HEADER, MAX_CLIENT_HEADER_CHARS, TOKEN_MAX_CHARS,
    TOKEN_MIN_CHARS, normalize_host_header, parse_client_header, peer_is_local, validate_api_token,
};
pub use control::{
    AppControlError, AppControlPort, FakeAppControl, LiveState, RecordedControlCall,
};
pub use errors::{ApiError, apply_security_headers};
pub use history::{
    ApiPage, DEFAULT_PAGE_LIMIT, MAX_CURSOR_CHARS, MAX_PAGE_LIMIT, MAX_SEARCH_QUERY_CHARS,
    StatsQuery, decode_cursor, encode_cursor, parse_rfc3339_tz,
};
pub use live::{
    DEFAULT_SSE_PING_INTERVAL, MAX_ACTION_TEXT_CHARS, MAX_ID_CHARS, MAX_NOTICE_TEXT_CHARS,
    MAX_NOTICE_TITLE_CHARS, MAX_RUN_BODY_BYTES, MAX_SMALL_BODY_BYTES, MAX_URL_CHARS,
    format_sse_frame, parse_event_types, parse_last_event_id,
};
pub use router::{ApiConfig, ApiState, DEFAULT_BIND_IP, build_router};
