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

Serve the standalone read-only RustyWhisper History REST API on a loopback address.
Requires OPENWHISPER_API_TOKEN (32-512 printable ASCII chars, no whitespace).
";

const MCP_USAGE: &str = "\
Usage: openwhisper-cli --mcp [--database <path>] [--read-only]

Run RustyWhisper's stdio JSON-RPC 2.0 MCP server backed by the local SQLite database.
";

const CHANNEL_USAGE: &str = "\
Usage: openwhisper-cli --channel

Run RustyWhisper's stdio Claude Code channel bridge (MCP over stdio + Live SSE).
Set OPENWHISPER_URL and OPENWHISPER_TOKEN to override the local address and token.
Another computer requires HTTPS and an explicit OPENWHISPER_TOKEN or OPENWHISPER_CHANNEL_TOKEN.
Also accepts OPENWHISPER_LIVE_API_URL and OPENWHISPER_CHANNEL_URL. Local connections
can use OPENWHISPER_API_TOKEN, OPENWHISPER_MCP_TOKEN or the OS credential store.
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

    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None => (arg, None),
        };
        let mut value = || inline.or_else(|| args.next().filter(|s| !s.starts_with("--")));
        match flag {
            "-h" | "--help" if inline.is_none() => return Ok(None),
            "--host" => {
                let val = value().ok_or("--host requires an IP address")?;
                host = parse_loopback_host(val)?;
            }
            "--port" => {
                let val = value().ok_or("--port requires a port number")?;
                let parsed: u16 = val
                    .parse()
                    .map_err(|_| format!("invalid --port value '{val}'"))?;
                if parsed == 0 {
                    return Err("--port must be between 1 and 65535".to_owned());
                }
                port = parsed;
            }
            "--database" => {
                let val = value().ok_or("--database requires a file path")?;
                if !val.trim().is_empty() {
                    database = Some(PathBuf::from(val));
                }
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

fn open_history_database(
    paths: &AppPaths,
    requested: Option<PathBuf>,
) -> Result<(Database, Option<DataLease>), &'static str> {
    let primary = paths.database_file();
    let path = requested.unwrap_or_else(|| primary.clone());
    let path = match (path.strip_prefix("~"), std::env::home_dir()) {
        (Ok(relative), Some(home)) => home.join(relative),
        _ => path,
    };
    let missing = "Database does not exist. Open RustyWhisper first or select --database.";
    let resolved = fs::canonicalize(path).map_err(|_| missing)?;
    if !resolved.is_file() {
        return Err(missing);
    }
    // Resolve both paths before comparing so a relative path or symlink
    // cannot let a startup restore replace a profile while the API serves it.
    let lease = if fs::canonicalize(primary).is_ok_and(|db| db == resolved) {
        Some(
            DataLease::acquire(
                &paths.data_dir,
                AppIdentity::openwhisper(),
                LeaseMode::Shared,
            )
            .map_err(|_| "Could not safely open application data. Try again after restore.")?,
        )
    } else {
        None
    };
    let db = Database::open_read_only(&resolved).map_err(|_| {
        "Could not read an existing compatible database. Open RustyWhisper first and verify --database."
    })?;
    Ok((db, lease))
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
    let (db, _lease) = match open_history_database(&paths, parsed.database) {
        Ok(pair) => pair,
        Err(err) => {
            eprintln!("openwhisper-cli --api: {err}");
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
    let opened = if parsed.read_only {
        open_history_database(&paths, parsed.database)
    } else {
        let db_path = parsed.database.unwrap_or_else(|| paths.database_file());
        Database::open(db_path)
            .map(|db| (db, None))
            .map_err(|_| "Could not open the database. Verify --database.")
    };
    let (db, _lease) = match opened {
        Ok(pair) => pair,
        Err(err) => {
            eprintln!("openwhisper-cli --mcp: {err}");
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

/// Classify the URL using the same parser as the actual HTTP client. Never
/// echo a user-supplied URL in diagnostics, since it may contain credentials.
fn local_channel_target(raw: &str) -> Result<bool, &'static str> {
    let invalid =
        "Set OPENWHISPER_URL to an HTTP or HTTPS address without credentials, query or fragment.";
    let url = reqwest::Url::parse(raw).map_err(|_| invalid)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
    {
        return Err(invalid);
    }
    let host = url.host_str().ok_or(invalid)?;
    let local = host.eq_ignore_ascii_case("localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|addr| addr.to_canonical().is_loopback());
    if !local && url.scheme() != "https" {
        return Err("OPENWHISPER_URL must use HTTPS to reach another computer.");
    }
    Ok(local)
}

/// Resolve the destination before reading local secrets. Only tokens
/// explicitly supplied for the channel may be sent to another computer.
pub fn resolve_channel_config_with<F>(
    data_root: &Path,
    credential_store: &dyn CredentialStore,
    env_lookup: F,
) -> Result<ChannelBridgeConfig, &'static str>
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
        .or_else(|| non_empty_env("OPENWHISPER_URL"))
        .unwrap_or_else(|| {
            let port = discover_channel_port(data_root).unwrap_or(DEFAULT_MCP_PORT);
            format!("http://127.0.0.1:{port}")
        });

    let local = local_channel_target(&base_url)?;
    let mut token =
        non_empty_env("OPENWHISPER_CHANNEL_TOKEN").or_else(|| non_empty_env("OPENWHISPER_TOKEN"));
    if local {
        token = token
            .or_else(|| non_empty_env("OPENWHISPER_API_TOKEN"))
            .or_else(|| non_empty_env("OPENWHISPER_MCP_TOKEN"))
            .or_else(|| lookup_channel_token_in_keyring(credential_store));
    } else if token.is_none() {
        return Err("Set OPENWHISPER_TOKEN to reach RustyWhisper on another computer.");
    }
    Ok(ChannelBridgeConfig { base_url, token })
}

/// Resolve `--channel` connection config from the current process environment, `<data_root>`,
/// and `credential_store`.
pub fn resolve_channel_config(
    data_root: &Path,
    credential_store: &dyn CredentialStore,
) -> Result<ChannelBridgeConfig, &'static str> {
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
        "OPENWHISPER_RUST_MCP_TOKEN",
        "OPENWHISPER_API_TOKEN",
        "OPENWHISPER_MCP_TOKEN",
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
pub fn build_channel_bridge_server(
    config: &ChannelBridgeConfig,
) -> std::io::Result<ChannelBridgeServer> {
    local_channel_target(&config.base_url)
        .map_err(|message| std::io::Error::new(std::io::ErrorKind::InvalidInput, message))?;
    let link = Arc::new(HttpChannelLink::new(
        config.base_url.clone(),
        config.token.clone(),
    )?);
    let mut server = ChannelBridgeServer::new(link);
    if let Some(ref token) = config.token {
        server = server.with_live_sse(ChannelSseConfig::new(
            config.base_url.clone(),
            token.clone(),
        ));
    }
    Ok(server)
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
    let server = build_channel_bridge_server(config)?;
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
    let config = match resolve_channel_config(&paths.data_dir, cred_store.as_ref()) {
        Ok(config) => config,
        Err(message) => {
            eprintln!("openwhisper-cli --channel: {message}");
            return 2;
        }
    };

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
    fn new(base_url: String, token: Option<String>) -> std::io::Result<Self> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(std::io::Error::other)?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            token,
            client,
        })
    }
}

impl ChannelLink for HttpChannelLink {
    fn notify<'a>(&'a self, text: &'a str, title: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let Some(ref token) = self.token else {
                return Err(
                    "RustyWhisper channel token is not configured (set OPENWHISPER_CHANNEL_TOKEN or OPENWHISPER_API_TOKEN)."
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
                    "Could not reach RustyWhisper. Make sure RustyWhisper is running with API & MCP on."
                        .to_owned()
                })?;
            if resp.status().is_success() {
                Ok(())
            } else {
                Err(format!(
                    "RustyWhisper refused the notification (HTTP {}).",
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

#[cfg(test)]
mod tests {
    use super::*;
    use ow_core::{MapEnv, TargetOs};

    #[test]
    fn history_api_supports_inline_and_separate_option_values() {
        let inline = parse_api_args(&["--port=9091".into(), "--database=path=example.db".into()])
            .unwrap()
            .unwrap();
        assert_eq!(inline.port, 9091);
        assert_eq!(inline.database, Some(PathBuf::from("path=example.db")));
        let separate = parse_api_args(&[
            "--port".into(),
            "9091".into(),
            "--database".into(),
            "path=example.db".into(),
        ])
        .unwrap()
        .unwrap();
        assert_eq!(inline.database, separate.database);
        assert_eq!(inline.port, separate.port);
        assert!(parse_api_args(&["--port=0".into()]).is_err());
        assert!(parse_api_args(&["--database".into(), "--port".into()]).is_err());
    }

    #[test]
    fn history_api_opens_only_existing_current_databases_and_leases_primary_aliases() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let id = AppIdentity::openwhisper();
        let env = MapEnv::new().with_var("OPENWHISPER_DATA_DIR", root.to_string_lossy());
        let paths = AppPaths::resolve(id, &env, TargetOs::current());
        let primary = paths.database_file();
        assert!(open_history_database(&paths, None).is_err());
        assert!(!primary.exists());
        let writable = Database::open(&primary).unwrap();
        let nested = root.join("nested");
        fs::create_dir(&nested).unwrap();
        let alias = nested.join("..").join(primary.file_name().unwrap());
        let (reader, lease) = open_history_database(&paths, Some(alias)).unwrap();
        assert!(lease.is_some());
        assert!(DataLease::acquire(root, id, LeaseMode::Exclusive).is_err());
        assert_eq!(
            reader.schema_version().unwrap(),
            ow_db::LATEST_SCHEMA_VERSION
        );
        let query_only: bool = reader
            .with_conn(|c| Ok(c.query_row("PRAGMA query_only", [], |row| row.get(0))?))
            .unwrap();
        assert!(query_only);
        assert!(
            reader
                .with_conn(|c| Ok(c.execute_batch("CREATE TABLE unwanted (id INTEGER)")?))
                .is_err()
        );
        drop((reader, lease));
        let exclusive = DataLease::acquire(root, id, LeaseMode::Exclusive).unwrap();
        assert!(open_history_database(&paths, None).is_err());
        let external = nested.join("other.db");
        let other = Database::open(&external).unwrap();
        let (_, lease) = open_history_database(&paths, Some(external)).unwrap();
        assert!(lease.is_none());
        drop((other, exclusive));
        writable
            .with_conn(|c| Ok(c.execute_batch("DELETE FROM schema_migrations WHERE version > 1")?))
            .unwrap();
        assert!(open_history_database(&paths, None).is_err());
        assert_eq!(writable.schema_version().unwrap(), 1);
    }
}
