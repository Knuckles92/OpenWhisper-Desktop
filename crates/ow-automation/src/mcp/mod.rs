//! OpenWhisper hand-rolled JSON-RPC 2.0 MCP server, 36 tools, MCP Events extension,
//! Claude Code channel bridge, and client setup snippet generator.

pub mod app_tools;
pub mod channel;
pub mod events;
pub mod protocol;
pub mod setup;
pub mod skills;
pub mod tools;

pub use channel::{
    CHANNEL_INSTRUCTIONS, ChannelBridgeServer, ChannelLink, ChannelSseConfig, FakeChannelLink,
    GAP_NOTICE, LiveApiChannelLink, MAX_CHANNEL_META_CHARS, MAX_CHANNEL_REPLY_CHARS,
    MAX_CHANNEL_TITLE_CHARS, ORIGIN_DICTATED, ORIGIN_OPENWHISPER, ORIGIN_PROGRAM, SseFrame,
    SseParser, channel_notification_envelope, channel_notification_params, clean_channel_meta,
    format_channel_tag, parse_reply_arguments, reply_tool_definition,
};
pub use events::{
    DEFAULT_TTL_MS, ERR_CALLBACK_ENDPOINT, ERR_FORBIDDEN, ERR_INVALID_PARAMS, ERR_NOT_FOUND,
    ERR_RESOURCE_EXHAUSTED, ERR_UNSUPPORTED, HostResolver, MAX_PAYLOAD_BYTES, MAX_SUBSCRIPTIONS,
    MAX_TTL_MS, MCP_EVENT_SECRET_PREFIX, MCP_EVENTS_PRINCIPAL, MIN_TTL_MS, MapHostResolver,
    McpEventSubscription, McpEventsError, McpEventsManager, OFF_MESSAGE, ORIGIN_LOCAL,
    ORIGIN_TAILSCALE, REQUEST_TIMEOUT_SECS, ROTATION_WINDOW_SECS, SECRET_MAX_BYTES,
    SECRET_MIN_BYTES, SystemHostResolver, VERIFY_CACHE_SECS, check_peer_ssrf,
    mcp_event_secret_name, normalize_event_arguments, parse_granted_ttl_ms, parse_mcp_iso,
    profile_event_secret_name, status_category, subscription_id, validate_callback_url,
};
pub use protocol::{
    CLIENT_CAPABILITIES_META_KEY, HANDSHAKE_VERSIONS, LATEST_HANDSHAKE_VERSION, MAX_MCP_BODY_BYTES,
    MODERN_PROTOCOL_VERSION, McpServer, McpTransportContext, PROTOCOL_VERSION_META_KEY,
    RPC_HEADER_MISMATCH, RPC_INTERNAL_ERROR, RPC_INVALID_PARAMS, RPC_INVALID_REQUEST,
    RPC_METHOD_NOT_FOUND, RPC_PARSE_ERROR, RPC_UNSUPPORTED_PROTOCOL_VERSION, SERVER_INFO_META_KEY,
    handle_http_mcp, is_handshake_version, negotiate_handshake_version,
};
pub use setup::{
    MCP_SERVER_KEY, TOKEN_PLACEHOLDER, agent_prompt, chatgpt_config, claude_channel_command,
    claude_channel_config, claude_command, client_config, curl_events_example,
};
pub use tools::{
    McpSessionPolicy, McpToolRegistry, McpToolResult, ToolDefinition, validate_setting_control,
};
