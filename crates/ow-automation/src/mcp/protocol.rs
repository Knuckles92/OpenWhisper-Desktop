//! Hand-rolled JSON-RPC 2.0 MCP server supporting stdio and Streamable HTTP (`POST /mcp`)
//! transports, protocol version negotiation (handshake revisions `2024-11-05`–`2025-11-25` and
//! per-request envelope `2026-07-28`), and MCP Events (`events/*`).

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::header::{ACCEPT, CONTENT_LENGTH, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use ow_core::AppInfo;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt as _, AsyncWrite, AsyncWriteExt as _};

use crate::api::control::AppControlPort;
use crate::api::errors::{ApiError, apply_security_headers};
use crate::api::router::ApiState;
use crate::mcp::events::{McpEventsError, McpEventsManager, ORIGIN_LOCAL};
use crate::mcp::setup::MCP_SERVER_KEY;
use crate::mcp::skills;
use crate::mcp::tools::McpToolRegistry;

/// Maximum JSON-RPC request body accepted over HTTP `/mcp` (64 KiB).
pub const MAX_MCP_BODY_BYTES: usize = 64 * 1024;

/// Latest handshake-wire protocol version.
pub const LATEST_HANDSHAKE_VERSION: &str = "2025-11-25";
/// Per-request envelope protocol version (`server/discover`).
pub const MODERN_PROTOCOL_VERSION: &str = "2026-07-28";
/// Supported handshake protocol versions (oldest first).
pub const HANDSHAKE_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

pub const PROTOCOL_VERSION_META_KEY: &str = "io.modelcontextprotocol/protocolVersion";
pub const CLIENT_CAPABILITIES_META_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
pub const SERVER_INFO_META_KEY: &str = "io.modelcontextprotocol/serverInfo";

// JSON-RPC 2.0 & MCP error codes
pub const RPC_PARSE_ERROR: i32 = -32700;
pub const RPC_INVALID_REQUEST: i32 = -32600;
pub const RPC_METHOD_NOT_FOUND: i32 = -32601;
pub const RPC_INVALID_PARAMS: i32 = -32602;
pub const RPC_INTERNAL_ERROR: i32 = -32603;
pub const RPC_HEADER_MISMATCH: i32 = -32020;
pub const RPC_UNSUPPORTED_PROTOCOL_VERSION: i32 = -32022;

/// Returns `true` if `version` is a supported handshake-wire MCP revision.
#[must_use]
pub fn is_handshake_version(version: &str) -> bool {
    HANDSHAKE_VERSIONS.contains(&version)
}

/// Negotiate handshake protocol version: echo requested version when supported,
/// else fall back to [`LATEST_HANDSHAKE_VERSION`].
#[must_use]
pub fn negotiate_handshake_version(requested: Option<&str>) -> &'static str {
    if let Some(req) = requested {
        for &supported in HANDSHAKE_VERSIONS {
            if supported == req {
                return supported;
            }
        }
    }
    LATEST_HANDSHAKE_VERSION
}

/// Optional HTTP transport metadata accompanying a JSON-RPC request.
#[derive(Debug, Clone, Default)]
pub struct McpTransportContext {
    pub protocol_version_header: Option<String>,
    pub mcp_method_header: Option<String>,
    pub mcp_name_header: Option<String>,
    pub origin: String,
}

impl McpTransportContext {
    #[must_use]
    pub fn local() -> Self {
        Self {
            origin: ORIGIN_LOCAL.to_owned(),
            ..Self::default()
        }
    }
}

/// Hand-rolled OpenWhisper JSON-RPC 2.0 MCP server.
pub struct McpServer {
    tools: Arc<McpToolRegistry>,
    control: Arc<dyn AppControlPort>,
    events: Option<Arc<McpEventsManager>>,
    server_name: String,
    server_version: String,
}

impl McpServer {
    #[must_use]
    pub fn new(
        tools: Arc<McpToolRegistry>,
        control: Arc<dyn AppControlPort>,
        events: Option<Arc<McpEventsManager>>,
    ) -> Self {
        let info = AppInfo::current();
        Self {
            tools,
            control,
            events,
            server_name: MCP_SERVER_KEY.to_owned(),
            server_version: info.version,
        }
    }

    /// Access the underlying tool registry.
    #[must_use]
    pub fn tools(&self) -> &McpToolRegistry {
        &self.tools
    }

    /// Access the optional MCP Events manager.
    #[must_use]
    pub fn events(&self) -> Option<&Arc<McpEventsManager>> {
        self.events.as_ref()
    }

    /// Handle one raw JSON-RPC 2.0 message string.
    ///
    /// Returns `Ok(Some(response_json))` for requests with an `id`, or `Ok(None)` for notifications.
    pub async fn handle_raw_json(&self, raw: &str, ctx: &McpTransportContext) -> Option<Value> {
        let trimmed = raw.trim_start_matches('\u{feff}').trim();
        if trimmed.is_empty() {
            return Some(rpc_error(Value::Null, RPC_PARSE_ERROR, "Parse error", None));
        }

        let parsed: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => return Some(rpc_error(Value::Null, RPC_PARSE_ERROR, "Parse error", None)),
        };

        let Some(obj) = parsed.as_object() else {
            return Some(rpc_error(
                Value::Null,
                RPC_INVALID_REQUEST,
                "Invalid Request",
                None,
            ));
        };

        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            let id = extract_valid_id(obj.get("id")).unwrap_or(Value::Null);
            return Some(rpc_error(id, RPC_INVALID_REQUEST, "Invalid Request", None));
        }

        let has_id = obj.contains_key("id");
        let id = if has_id {
            match extract_valid_id(obj.get("id")) {
                Some(valid_id) => Some(valid_id),
                None => {
                    return Some(rpc_error(
                        Value::Null,
                        RPC_INVALID_REQUEST,
                        "Invalid Request",
                        None,
                    ));
                }
            }
        } else {
            None
        };

        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            return id
                .map(|req_id| rpc_error(req_id, RPC_INVALID_REQUEST, "Invalid Request", None));
        };

        let params = match obj.get("params") {
            None | Some(Value::Null) => Value::Object(serde_json::Map::new()),
            Some(Value::Object(map)) => Value::Object(map.clone()),
            Some(_) => {
                return id
                    .map(|req_id| rpc_error(req_id, RPC_INVALID_PARAMS, "Invalid params", None));
            }
        };

        // Notifications carry no `id` and never produce a JSON-RPC reply.
        let req_id = id?;

        // Detect modern 2026-07-28 per-request envelope wire.
        let is_modern = ctx
            .protocol_version_header
            .as_deref()
            .is_some_and(|v| v == MODERN_PROTOCOL_VERSION)
            || params
                .get("_meta")
                .and_then(|m| m.get(PROTOCOL_VERSION_META_KEY))
                .and_then(Value::as_str)
                .is_some_and(|v| v == MODERN_PROTOCOL_VERSION);

        if is_modern {
            if let Err(err_resp) = self.validate_modern_envelope(&req_id, method, &params, ctx) {
                return Some(err_resp);
            }
        } else if let Some(ref hdr_ver) = ctx.protocol_version_header
            && !is_handshake_version(hdr_ver)
        {
            return Some(rpc_error(
                req_id,
                RPC_UNSUPPORTED_PROTOCOL_VERSION,
                format!("Unsupported MCP protocol version: {hdr_ver}"),
                None,
            ));
        }

        let origin = if ctx.origin.is_empty() {
            ORIGIN_LOCAL
        } else {
            ctx.origin.as_str()
        };

        let result = self
            .dispatch_method(method, &params, is_modern, origin)
            .await;

        Some(match result {
            Ok(mut res) => {
                if is_modern {
                    res = self.stamp_modern_result(method, res);
                }
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": res,
                })
            }
            Err((code, message, data)) => rpc_error(req_id, code, message, data),
        })
    }

    fn validate_modern_envelope(
        &self,
        req_id: &Value,
        method: &str,
        params: &Value,
        ctx: &McpTransportContext,
    ) -> Result<(), Value> {
        let Some(meta) = params.get("_meta").and_then(Value::as_object) else {
            return Err(rpc_error(
                req_id.clone(),
                RPC_INVALID_PARAMS,
                "Missing _meta envelope for protocol version 2026-07-28.",
                None,
            ));
        };
        let Some(pv) = meta.get(PROTOCOL_VERSION_META_KEY).and_then(Value::as_str) else {
            return Err(rpc_error(
                req_id.clone(),
                RPC_INVALID_PARAMS,
                "Missing protocolVersion in _meta.",
                None,
            ));
        };
        if pv != MODERN_PROTOCOL_VERSION {
            return Err(rpc_error(
                req_id.clone(),
                RPC_UNSUPPORTED_PROTOCOL_VERSION,
                format!("Unsupported MCP protocol version: {pv}"),
                None,
            ));
        }
        if !meta
            .get(CLIENT_CAPABILITIES_META_KEY)
            .is_some_and(Value::is_object)
        {
            return Err(rpc_error(
                req_id.clone(),
                RPC_INVALID_PARAMS,
                "Missing clientCapabilities in _meta.",
                None,
            ));
        }
        if let Some(ref hdr_method) = ctx.mcp_method_header
            && hdr_method != method
        {
            return Err(rpc_error(
                req_id.clone(),
                RPC_HEADER_MISMATCH,
                "Mcp-Method header does not match JSON-RPC method.",
                None,
            ));
        }
        if method == "tools/call"
            && let Some(ref hdr_name) = ctx.mcp_name_header
            && let Some(tool_name) = params.get("name").and_then(Value::as_str)
            && hdr_name != tool_name
        {
            return Err(rpc_error(
                req_id.clone(),
                RPC_HEADER_MISMATCH,
                "Mcp-Name header does not match tool name.",
                None,
            ));
        }
        Ok(())
    }

    async fn dispatch_method(
        &self,
        method: &str,
        params: &Value,
        is_modern: bool,
        origin: &str,
    ) -> Result<Value, (i32, String, Option<Value>)> {
        match method {
            "initialize" => {
                if is_modern {
                    return Err((
                        RPC_METHOD_NOT_FOUND,
                        "Method not found on protocol revision 2026-07-28; use server/discover."
                            .to_owned(),
                        None,
                    ));
                }
                let requested = params.get("protocolVersion").and_then(Value::as_str);
                let negotiated = negotiate_handshake_version(requested);
                Ok(json!({
                    "protocolVersion": negotiated,
                    "capabilities": self.capabilities(),
                    "serverInfo": self.server_info(),
                    "instructions": self.instructions(),
                }))
            }
            "server/discover" => Ok(json!({
                "protocolVersion": MODERN_PROTOCOL_VERSION,
                "capabilities": self.capabilities(),
                "serverInfo": self.server_info(),
                "instructions": self.instructions(),
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({
                "tools": self.tools.list_tools(),
            })),
            "tools/call" => {
                let Some(tool_name) = params.get("name").and_then(Value::as_str) else {
                    return Err((
                        RPC_INVALID_PARAMS,
                        "tools/call requires string field 'name'.".to_owned(),
                        None,
                    ));
                };
                let arguments = match params.get("arguments") {
                    None | Some(Value::Null) => Value::Object(serde_json::Map::new()),
                    Some(v @ Value::Object(_)) => v.clone(),
                    Some(_) => {
                        return Err((
                            RPC_INVALID_PARAMS,
                            "tools/call 'arguments' must be an object.".to_owned(),
                            None,
                        ));
                    }
                };
                let Some(res) = self.tools.call(tool_name, &arguments) else {
                    return Ok(crate::mcp::tools::McpToolResult::err(
                        tool_name,
                        format!("Unknown tool: {tool_name}"),
                    )
                    .to_mcp_json());
                };
                Ok(res.to_mcp_json())
            }
            "resources/list" => Ok(skills::resources()),
            "resources/read" | "skills/get" => {
                let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
                if method == "skills/get" {
                    skills::get(uri)
                } else {
                    skills::read(uri)
                }
                .map_err(|message| (RPC_INVALID_PARAMS, message, None))
            }
            "skills/list" => Ok(skills::list()),
            "resources/templates/list" => Ok(json!({ "resourceTemplates": [] })),
            "prompts/list" => Ok(json!({ "prompts": [] })),
            "events/list" => {
                let mgr = self.require_events_mgr()?;
                let settings = self.control.get_settings();
                mgr.list_events(&settings).map_err(events_err_to_rpc)
            }
            "events/subscribe" => {
                let mgr = self.require_events_mgr()?;
                let settings = self.control.get_settings();
                mgr.subscribe(params, &settings, origin)
                    .await
                    .map_err(events_err_to_rpc)
            }
            "events/unsubscribe" => {
                let mgr = self.require_events_mgr()?;
                let settings = self.control.get_settings();
                mgr.unsubscribe(params, &settings)
                    .map_err(events_err_to_rpc)
            }
            _ => Err((
                RPC_METHOD_NOT_FOUND,
                format!("Method not found: {method}"),
                None,
            )),
        }
    }

    fn require_events_mgr(&self) -> Result<&Arc<McpEventsManager>, (i32, String, Option<Value>)> {
        if !self.tools.policy().allow_events {
            return Err((
                crate::mcp::events::ERR_FORBIDDEN,
                crate::mcp::events::OFF_MESSAGE.to_owned(),
                None,
            ));
        }
        self.events.as_ref().ok_or_else(|| {
            (
                crate::mcp::events::ERR_FORBIDDEN,
                crate::mcp::events::OFF_MESSAGE.to_owned(),
                None,
            )
        })
    }

    fn capabilities(&self) -> Value {
        let mut caps = serde_json::Map::new();
        caps.insert("tools".to_owned(), json!({ "listChanged": false }));
        caps.insert("resources".to_owned(), json!({}));
        caps.insert("prompts".to_owned(), json!({}));
        caps.insert(
            "extensions".to_owned(),
            json!({ skills::SKILLS_EXTENSION: {} }),
        );
        if self.tools.policy().allow_events
            && let Some(ref mgr) = self.events
        {
            let settings = self.control.get_settings();
            if mgr.is_active(&settings) {
                caps.insert("events".to_owned(), json!({}));
            }
        }
        Value::Object(caps)
    }

    fn server_info(&self) -> Value {
        json!({
            "name": self.server_name,
            "version": self.server_version,
        })
    }

    fn instructions(&self) -> &'static str {
        include_str!("instructions.txt").trim_ascii_end()
    }

    fn stamp_modern_result(&self, method: &str, mut res: Value) -> Value {
        let result_type = match method {
            "server/discover" => "DiscoverResult",
            "tools/list" => "ListToolsResult",
            "tools/call" => "CallToolResult",
            "resources/list" => "ListResourcesResult",
            "prompts/list" => "ListPromptsResult",
            _ => "Result",
        };
        if let Some(obj) = res.as_object_mut() {
            obj.insert("resultType".to_owned(), json!(result_type));
            obj.insert(
                "_meta".to_owned(),
                json!({
                    SERVER_INFO_META_KEY: self.server_info(),
                }),
            );
        }
        res
    }

    /// Serve newline-delimited JSON-RPC 2.0 MCP requests over async stdio streams.
    pub async fn serve_stdio<R, W>(&self, mut reader: R, mut writer: W) -> std::io::Result<()>
    where
        R: AsyncBufRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let ctx = McpTransportContext::local();
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).await?;
            if n == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(response) = self.handle_raw_json(trimmed, &ctx).await {
                let mut encoded = serde_json::to_string(&response).unwrap_or_default();
                encoded.push('\n');
                writer.write_all(encoded.as_bytes()).await?;
                writer.flush().await?;
            }
        }
        Ok(())
    }
}

/// Axum handler for Streamable HTTP `POST /mcp`.
pub async fn handle_http_mcp(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(ref mcp) = state.mcp else {
        return ApiError::unavailable("MCP server is not enabled.").into_response();
    };

    // Enforce 64 KiB body limit before reading/parsing.
    if let Some(cl) = headers.get(CONTENT_LENGTH).and_then(|v| v.to_str().ok())
        && let Ok(declared) = cl.trim().parse::<usize>()
        && declared > MAX_MCP_BODY_BYTES
    {
        return ApiError::request_too_large().into_response();
    }
    if body.len() > MAX_MCP_BODY_BYTES {
        return ApiError::request_too_large().into_response();
    }

    // Validate Content-Type: application/json
    let content_type = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if media_type != "application/json" {
        return ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "Content-Type must be application/json.",
        )
        .into_response();
    }

    // Validate Accept header (must accept application/json, application/*, or */*).
    let accept = headers
        .get(ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let accepts_json = accept.is_empty()
        || accept.contains("application/json")
        || accept.contains("application/*")
        || accept.contains("*/*");
    if !accepts_json {
        return ApiError::new(
            StatusCode::NOT_ACCEPTABLE,
            "not_acceptable",
            "Accept header must include application/json.",
        )
        .into_response();
    }

    let Ok(raw_text) = std::str::from_utf8(&body) else {
        return (
            StatusCode::OK,
            Json(rpc_error(Value::Null, RPC_PARSE_ERROR, "Parse error", None)),
        )
            .into_response();
    };

    let ctx = McpTransportContext {
        protocol_version_header: headers
            .get("mcp-protocol-version")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned),
        mcp_method_header: headers
            .get("mcp-method")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned),
        mcp_name_header: headers
            .get("mcp-name")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned),
        origin: ORIGIN_LOCAL.to_owned(),
    };

    let mut resp = match mcp.handle_raw_json(raw_text, &ctx).await {
        Some(reply) => (StatusCode::OK, Json(reply)).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    };
    apply_security_headers(resp.headers_mut());
    resp
}

fn extract_valid_id(raw: Option<&Value>) -> Option<Value> {
    match raw? {
        Value::String(s) => Some(Value::String(s.clone())),
        Value::Number(n) if n.is_i64() || n.is_u64() => Some(Value::Number(n.clone())),
        _ => None,
    }
}

fn rpc_error(id: Value, code: i32, message: impl Into<String>, data: Option<Value>) -> Value {
    let mut err_obj = serde_json::Map::new();
    err_obj.insert("code".to_owned(), json!(code));
    err_obj.insert("message".to_owned(), json!(message.into()));
    if let Some(d) = data {
        err_obj.insert("data".to_owned(), d);
    }
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": Value::Object(err_obj),
    })
}

fn events_err_to_rpc(err: McpEventsError) -> (i32, String, Option<Value>) {
    (err.code, err.message, err.data)
}
