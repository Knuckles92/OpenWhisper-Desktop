//! Standalone `--api`, `--mcp`, and `--channel` headless service runners
//! backed by `ow-automation` and `ow-db`.

use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ow_automation::api::{
    ApiConfig, ApiState, AuthConfig, CHANNEL_CLIENT_NAME, CLIENT_HEADER, FakeAppControl,
    build_router, validate_api_token,
};
use ow_automation::hooks::event_bus::EventBus;
use ow_automation::hooks::filters::FilterLeaseRegistry;
use ow_automation::hooks::webhooks::BoxFuture;
use ow_automation::mcp::{
    ChannelBridgeServer, ChannelLink, ChannelSseConfig, McpServer, McpSessionPolicy,
    McpToolRegistry,
};
use ow_automation::{DEFAULT_HISTORY_API_PORT, DEFAULT_MCP_PORT};
use ow_core::{AppIdentity, AppPaths, AppSettings};
use ow_db::{DataLease, Database, LeaseMode};
use ow_platform::credentials::{CredentialStore, default_credential_store};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncWrite, BufReader};

const API_USAGE: &str = "\
Usage: openwhisper-cli --api [--host 127.0.0.1] [--port 8766] [--database <path>]

Serve the standalone read-only OpenWhisper History REST API on a loopback address.
Requires OPENWHISPER_API_TOKEN (32-512 printable ASCII chars, no whitespace).
";

const MCP_USAGE: &str = "\
Usage: openwhisper-cli --mcp [--database <path>] [--read-only]

Run OpenWhisper's stdio JSON-RPC 2.0 MCP server backed by the local SQLite database.
";

const CHANNEL_USAGE: &str = "\
Usage: openwhisper-cli --channel

Run OpenWhisper's stdio Claude Code channel bridge (MCP over stdio + Live SSE).
Auto-discovers live_api_port / mcp_port from <data_root>/openwhisper_settings.json
and bearer token from the OS credential store (OPENWHISPER_MCP_TOKEN / OPENWHISPER_API_TOKEN),
with overrides via OPENWHISPER_LIVE_API_URL / OPENWHISPER_CHANNEL_URL and
OPENWHISPER_CHANNEL_TOKEN / OPENWHISPER_API_TOKEN / OPENWHISPER_MCP_TOKEN.
";

/// Parsed arguments for `--api`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiArgs {
    pub host: IpAddr,
    pub port: u16,
    pub database: Option<PathBuf>,
}

/// Parse arguments after `--api`.
pub fn parse_api_args(args: &[String]) -> Result<Option<ApiArgs>, String> {
    let mut host = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let mut port = DEFAULT_HISTORY_API_PORT;
    let mut database: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => return Ok(None),
            "--host" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "--host requires an IP address".to_owned())?;
                host = parse_loopback_host(val)?;
                i += 2;
            }
            "--port" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "--port requires a port number".to_owned())?;
                let parsed: u16 = val
                    .parse()
                    .map_err(|_| format!("invalid --port value '{val}'"))?;
                if parsed == 0 {
                    return Err("--port must be between 1 and 65535".to_owned());
                }
                port = parsed;
                i += 2;
            }
            "--database" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "--database requires a file path".to_owned())?;
                if !val.trim().is_empty() {
                    database = Some(PathBuf::from(val));
                }
                i += 2;
            }
            other => {
                return Err(format!("unrecognized argument: {other}"));
            }
        }
    }

    Ok(Some(ApiArgs {
        host,
        port,
        database,
    }))
}

fn parse_loopback_host(raw: &str) -> Result<IpAddr, String> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("localhost") {
        return Ok(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    let ip: IpAddr = trimmed
        .parse()
        .map_err(|_| format!("invalid --host IP address '{trimmed}'"))?;
    if !ip.is_loopback() {
        return Err(format!(
            "--host must be a loopback address (127.0.0.1, ::1, or localhost), got '{trimmed}'"
        ));
    }
    Ok(ip)
}

/// Run the `--api` standalone loopback History REST API command.
pub fn run_api_command(args: &[String]) -> i32 {
    let parsed = match parse_api_args(args) {
        Ok(Some(opts)) => opts,
        Ok(None) => {
            print!("{API_USAGE}");
            return 0;
        }
        Err(msg) => {
            eprintln!("openwhisper-cli --api: error: {msg}\n\n{API_USAGE}");
            return 2;
        }
    };

    let token = match std::env::var("OPENWHISPER_API_TOKEN") {
        Ok(t) if !t.is_empty() => t,
        _ => {
            eprintln!(
                "openwhisper-cli --api: error: set OPENWHISPER_API_TOKEN to a randomly generated token of at least 32 characters."
            );
            return 2;
        }
    };
    if let Err(err) = validate_api_token(&token) {
        eprintln!("openwhisper-cli --api: error: {err}");
        return 2;
    }

    let auth = match AuthConfig::loopback(token) {
        Ok(a) => a,
        Err(err) => {
            eprintln!("openwhisper-cli --api: error: {err}");
            return 2;
        }
    };

    let paths = AppPaths::resolve_current();
    let db_path = parsed.database.unwrap_or_else(|| paths.database_file());
    let using_primary = db_path == paths.database_file();

    let _lease = if using_primary {
        match DataLease::acquire(
            &paths.data_dir,
            AppIdentity::openwhisper(),
            LeaseMode::Shared,
        ) {
            Ok(lease) => Some(lease),
            Err(err) => {
                eprintln!("openwhisper-cli --api: could not safely open application data: {err}");
                return 1;
            }
        }
    } else {
        None
    };

    let db = match Database::open(&db_path) {
        Ok(db) => db,
        Err(err) => {
            eprintln!(
                "openwhisper-cli --api: failed to open database {}: {err}",
                db_path.display()
            );
            return 1;
        }
    };

    let settings = load_settings_or_default(&paths.settings_file());
    let mut config = ApiConfig::history_only(auth);
    config.bind_ip = parsed.host;
    config.port = parsed.port;
    let addr = config.socket_addr();

    let state = Arc::new(ApiState {
        config,
        db,
        bus: EventBus::default(),
        leases: FilterLeaseRegistry::default(),
        control: Arc::new(FakeAppControl::new(settings)),
        mcp: None,
    });

    let router = build_router(state);

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("openwhisper-cli --api: failed to create async runtime: {err}");
            return 1;
        }
    };

    let outcome = rt.block_on(async move {
        let listener = tokio::net::TcpListener::bind(addr)
            .await
            .map_err(|e| format!("failed to bind {addr}: {e}"))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| format!("failed reading local address: {e}"))?;
        eprintln!("History API: serving on http://{local_addr} (press Ctrl+C to quit)");
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await
            .map_err(|e| format!("HTTP server error: {e}"))
    });

    match outcome {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("openwhisper-cli --api: {err}");
            1
        }
    }
}

/// Parsed arguments for `--mcp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpArgs {
    pub database: Option<PathBuf>,
    pub read_only: bool,
}

/// Parse arguments after `--mcp`.
pub fn parse_mcp_args(args: &[String]) -> Result<Option<McpArgs>, String> {
    let mut database: Option<PathBuf> = None;
    let mut read_only = false;
    let mut i = 0;

    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => return Ok(None),
            "--read-only" => {
                read_only = true;
                i += 1;
            }
            "--database" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "--database requires a file path".to_owned())?;
                if !val.trim().is_empty() {
                    database = Some(PathBuf::from(val));
                }
                i += 2;
            }
            other => {
                return Err(format!("unrecognized argument: {other}"));
            }
        }
    }

    Ok(Some(McpArgs {
        database,
        read_only,
    }))
}

/// Run the `--mcp` stdio JSON-RPC 2.0 MCP server command.
pub fn run_mcp_command(args: &[String]) -> i32 {
    let parsed = match parse_mcp_args(args) {
        Ok(Some(opts)) => opts,
        Ok(None) => {
            print!("{MCP_USAGE}");
            return 0;
        }
        Err(msg) => {
            eprintln!("openwhisper-cli --mcp: error: {msg}\n\n{MCP_USAGE}");
            return 2;
        }
    };

    let paths = AppPaths::resolve_current();
    let db_path = parsed.database.unwrap_or_else(|| paths.database_file());
    let db = match Database::open(&db_path) {
        Ok(db) => db,
        Err(err) => {
            eprintln!(
                "openwhisper-cli --mcp: failed to open database {}: {err}",
                db_path.display()
            );
            return 1;
        }
    };

    let settings = load_settings_or_default(&paths.settings_file());
    let policy = if parsed.read_only {
        McpSessionPolicy::read_only_saved()
    } else {
        McpSessionPolicy::saved_only()
    };

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("openwhisper-cli --mcp: failed to create async runtime: {err}");
            return 1;
        }
    };

    let outcome = rt.block_on(async move {
        let reader = BufReader::new(tokio::io::stdin());
        let writer = tokio::io::stdout();
        serve_mcp_stdio(db, settings, policy, reader, writer).await
    });

    match outcome {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("openwhisper-cli --mcp: {err}");
            1
        }
    }
}

/// Run the OpenWhisper MCP server over arbitrary async stdio streams.
pub async fn serve_mcp_stdio<R, W>(
    db: Database,
    settings: AppSettings,
    policy: McpSessionPolicy,
    reader: R,
    writer: W,
) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let control = Arc::new(FakeAppControl::new(settings));
    let bus = EventBus::default();
    let tools = Arc::new(McpToolRegistry::new(db, control.clone(), bus, policy));
    let server = McpServer::new(tools, control, None);
    server.serve_stdio(reader, writer).await
}

/// Resolved connection settings for `--channel` (reply POSTs + live SSE stream).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelBridgeConfig {
    /// Base URL of the desktop Live API / MCP server (e.g. `http://127.0.0.1:8767`).
    pub base_url: String,
    /// Optional bearer token for `Authorization: Bearer <token>`.
    pub token: Option<String>,
}

/// Resolve `--channel` connection config using an injectable environment lookup and credential
/// store (for deterministic testing).
///
/// Base URL precedence:
/// 1. `OPENWHISPER_LIVE_API_URL`
/// 2. `OPENWHISPER_CHANNEL_URL`
/// 3. `<data_root>/openwhisper_settings.json` (`live_api_port`, then `mcp_port`)
/// 4. `http://127.0.0.1:8767` (`DEFAULT_MCP_PORT`)
///
/// Bearer token precedence:
/// 1. `OPENWHISPER_CHANNEL_TOKEN`
/// 2. `OPENWHISPER_API_TOKEN`
/// 3. `OPENWHISPER_MCP_TOKEN`
/// 4. OS keyring (`CredentialStore`) under service `"OpenWhisper"` for
///    `OPENWHISPER_MCP_TOKEN`, `OPENWHISPER_API_TOKEN`, or `OPENWHISPER_CHANNEL_TOKEN`.
pub fn resolve_channel_config_with<F>(
    data_root: &Path,
    credential_store: &dyn CredentialStore,
    env_lookup: F,
) -> ChannelBridgeConfig
where
    F: Fn(&str) -> Option<String>,
{
    let non_empty_env = |key: &str| {
        env_lookup(key)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };

    let base_url = non_empty_env("OPENWHISPER_LIVE_API_URL")
        .or_else(|| non_empty_env("OPENWHISPER_CHANNEL_URL"))
        .unwrap_or_else(|| {
            let port = discover_channel_port(data_root).unwrap_or(DEFAULT_MCP_PORT);
            format!("http://127.0.0.1:{port}")
        });

    let token = non_empty_env("OPENWHISPER_CHANNEL_TOKEN")
        .or_else(|| non_empty_env("OPENWHISPER_API_TOKEN"))
        .or_else(|| non_empty_env("OPENWHISPER_MCP_TOKEN"))
        .or_else(|| lookup_channel_token_in_keyring(credential_store));

    ChannelBridgeConfig { base_url, token }
}

/// Resolve `--channel` connection config from the current process environment, `<data_root>`,
/// and `credential_store`.
pub fn resolve_channel_config(
    data_root: &Path,
    credential_store: &dyn CredentialStore,
) -> ChannelBridgeConfig {
    resolve_channel_config_with(data_root, credential_store, |key| std::env::var(key).ok())
}

fn discover_channel_port(data_root: &Path) -> Option<u16> {
    let settings_path = data_root.join(AppIdentity::openwhisper().settings_file);
    let raw = fs::read_to_string(&settings_path).ok()?;
    let json_val: Value = serde_json::from_str(&raw).ok()?;

    // Prefer explicit `live_api_port` if present and valid (1..=65535).
    if let Some(live_port) = json_val
        .get("live_api_port")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .filter(|&p| p > 0)
    {
        return Some(live_port);
    }

    // Fall back to `mcp_port` from raw JSON or parsed AppSettings.
    if let Some(mcp_port) = json_val
        .get("mcp_port")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .filter(|&p| p > 0)
    {
        return Some(mcp_port);
    }

    let parsed = AppSettings::from_json_str(&raw).ok()?;
    (parsed.automation.mcp_port > 0).then_some(parsed.automation.mcp_port)
}

fn lookup_channel_token_in_keyring(store: &dyn CredentialStore) -> Option<String> {
    let service = AppIdentity::openwhisper().credential_service;
    for key in [
        "OPENWHISPER_MCP_TOKEN",
        "OPENWHISPER_API_TOKEN",
        "OPENWHISPER_CHANNEL_TOKEN",
    ] {
        if let Ok(Some(secret)) = store.get(service, key) {
            let trimmed = secret.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

/// Build a [`ChannelBridgeServer`] wired with both HTTP reply notices and live SSE forwarding
/// (`GET /v1/events?types=channel.message` with `Last-Event-ID` reconnect) when a bearer token
/// is configured.
#[must_use]
pub fn build_channel_bridge_server(config: &ChannelBridgeConfig) -> ChannelBridgeServer {
    let link = Arc::new(HttpChannelLink::new(
        config.base_url.clone(),
        config.token.clone(),
    ));
    let mut server = ChannelBridgeServer::new(link);
    if let Some(ref token) = config.token {
        server = server.with_live_sse(ChannelSseConfig::new(
            config.base_url.clone(),
            token.clone(),
        ));
    }
    server
}

/// Run the OpenWhisper Claude Code channel bridge over arbitrary async stdio streams,
/// including live SSE forwarding (`GET /v1/events?types=channel.message`).
pub async fn run_channel_bridge<R, W>(
    config: &ChannelBridgeConfig,
    reader: R,
    writer: W,
) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let server = build_channel_bridge_server(config);
    server.serve_stdio(reader, writer).await
}

/// Run the `--channel` stdio Claude Code channel bridge command.
pub fn run_channel_command(args: &[String]) -> i32 {
    if !args.is_empty() {
        if args.len() == 1 && (args[0] == "-h" || args[0] == "--help") {
            print!("{CHANNEL_USAGE}");
            return 0;
        }
        eprintln!(
            "openwhisper-cli --channel: unexpected arguments. Run --channel --help for usage."
        );
        return 2;
    }

    let paths = AppPaths::resolve_current();
    let cred_store = default_credential_store();
    let config = resolve_channel_config(&paths.data_dir, cred_store.as_ref());

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("openwhisper-cli --channel: failed to create async runtime: {err}");
            return 1;
        }
    };

    let outcome = rt.block_on(async move {
        let reader = BufReader::new(tokio::io::stdin());
        let writer = tokio::io::stdout();
        run_channel_bridge(&config, reader, writer).await
    });

    match outcome {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("openwhisper-cli --channel: {err}");
            1
        }
    }
}

struct HttpChannelLink {
    base_url: String,
    token: Option<String>,
    client: reqwest::Client,
}

impl HttpChannelLink {
    fn new(base_url: String, token: Option<String>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_default();
        Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            token,
            client,
        }
    }
}

impl ChannelLink for HttpChannelLink {
    fn notify<'a>(&'a self, text: &'a str, title: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let Some(ref token) = self.token else {
                return Err(
                    "OpenWhisper channel token is not configured (set OPENWHISPER_CHANNEL_TOKEN or OPENWHISPER_API_TOKEN)."
                        .to_owned(),
                );
            };
            let url = format!("{}/v1/notify", self.base_url);
            let mut body = serde_json::Map::new();
            body.insert("text".to_owned(), json!(text));
            if !title.is_empty() {
                body.insert("title".to_owned(), json!(title));
            }
            let resp = self
                .client
                .post(&url)
                .bearer_auth(token)
                .header(CLIENT_HEADER, CHANNEL_CLIENT_NAME)
                .json(&serde_json::Value::Object(body))
                .send()
                .await
                .map_err(|_| {
                    "Could not reach OpenWhisper. Make sure OpenWhisper is running with API & MCP on."
                        .to_owned()
                })?;
            if resp.status().is_success() {
                Ok(())
            } else {
                Err(format!(
                    "OpenWhisper refused the notification (HTTP {}).",
                    resp.status().as_u16()
                ))
            }
        })
    }
}

fn load_settings_or_default(path: &Path) -> AppSettings {
    if !path.is_file() {
        return AppSettings::default();
    }
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| AppSettings::from_json_str(&raw).ok())
        .unwrap_or_default()
}
