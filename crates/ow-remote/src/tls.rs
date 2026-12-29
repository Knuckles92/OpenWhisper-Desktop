//! Self-signed X.509 host identity, SHA-256 certificate pinning (`rustls`), and TLS WebSocket
//! server/client transport helpers.

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rand::RngCore;
use rcgen::{
    CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    SerialNumber,
};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, DigitallySignedStruct, Error as RustlsError, ServerConfig, SignatureScheme,
};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream as ClientTlsStream;
use tokio_rustls::server::TlsStream as ServerTlsStream;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{WebSocketStream, accept_hdr_async_with_config, client_async_with_config};
use tracing::{info, warn};

use crate::RemoteError;
use crate::wire::{
    ENGINE_PATH, MAX_MESSAGE_BYTES, NOT_FOUND_BODY, certificate_fingerprint, constant_time_eq,
    format_address,
};

/// Host certificate filename stored in the app data root.
pub const HOST_CERT_FILE: &str = "remote_engine_host_cert.pem";

/// Host private key filename stored in the app data root.
pub const HOST_KEY_FILE: &str = "remote_engine_host_key.pem";

#[allow(deprecated)]
fn ring_crypto_provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Host TLS identity (self-signed ECDSA P-256 certificate + PKCS#8 private key).
#[derive(Debug, Clone)]
pub struct HostIdentity {
    pub cert_pem: String,
    pub key_pem: String,
    pub cert_der: Vec<u8>,
    pub fingerprint: String,
}

impl HostIdentity {
    /// Generates a fresh self-signed ECDSA P-256 X.509 certificate in memory.
    ///
    /// Matches OpenWhisper's certificate layout:
    /// - CommonName `"<product> host <hostname>"` truncated to 64 characters
    /// - Random positive 159-bit serial number
    /// - Valid from now - 1 day to now + 7,300 days (20 years)
    /// - Signed with ECDSA P-256 + SHA-256
    pub fn generate(product: &str, hostname: &str) -> Result<Self, RemoteError> {
        let key_pair = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
            .map_err(|e| RemoteError::Tls(format!("Failed to generate EC P-256 key: {e}")))?;

        let cn: String = format!("{product} host {hostname}")
            .chars()
            .take(64)
            .collect();

        let mut params = CertificateParams::new(Vec::<String>::new())
            .map_err(|e| RemoteError::Tls(format!("Failed to build certificate params: {e}")))?;
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, cn);
        params.distinguished_name = dn;
        params.is_ca = IsCa::NoCa;
        params.use_authority_key_identifier_extension = false;
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];

        // Random positive integer below 2^159 (20 bytes, MSB masked to 0x7F and guaranteed non-zero).
        let mut serial_bytes = [0u8; 20];
        rand::rngs::OsRng.fill_bytes(&mut serial_bytes);
        serial_bytes[0] &= 0x7F;
        if serial_bytes.iter().all(|&b| b == 0) {
            serial_bytes[19] = 1;
        }
        params.serial_number = Some(SerialNumber::from_slice(&serial_bytes));

        let now = chrono::Utc::now();
        let not_before = now - chrono::Duration::days(1);
        let not_after = now + chrono::Duration::days(7_300);
        params.not_before = rcgen::date_time_ymd(
            not_before.format("%Y").to_string().parse().unwrap_or(2025),
            not_before.format("%m").to_string().parse().unwrap_or(1),
            not_before.format("%d").to_string().parse().unwrap_or(1),
        );
        params.not_after = rcgen::date_time_ymd(
            not_after.format("%Y").to_string().parse().unwrap_or(2045),
            not_after.format("%m").to_string().parse().unwrap_or(1),
            not_after.format("%d").to_string().parse().unwrap_or(1),
        );

        let cert = params
            .self_signed(&key_pair)
            .map_err(|e| RemoteError::Tls(format!("Failed to self-sign host cert: {e}")))?;
        let cert_der = cert.der().to_vec();
        let fingerprint = certificate_fingerprint(&cert_der);
        let cert_pem = cert.pem();
        let key_pem = key_pair.serialize_pem();

        Ok(Self {
            cert_pem,
            key_pem,
            cert_der,
            fingerprint,
        })
    }

    /// Loads an existing host identity from PEM strings and validates key + certificate parsing.
    pub fn from_pem(cert_pem: String, key_pem: String) -> Result<Self, RemoteError> {
        let certs = parse_certs_pem(&cert_pem)?;
        let Some(leaf) = certs.first() else {
            return Err(RemoteError::Tls(
                "Host certificate PEM contains no certificates".to_owned(),
            ));
        };
        let _key = parse_private_key_pem(&key_pem)?;
        let cert_der = leaf.as_ref().to_vec();
        let fingerprint = certificate_fingerprint(&cert_der);
        Ok(Self {
            cert_pem,
            key_pem,
            cert_der,
            fingerprint,
        })
    }

    /// Builds a `rustls::ServerConfig` for this identity (TLS 1.2+, session tickets disabled).
    pub fn server_config(&self) -> Result<Arc<ServerConfig>, RemoteError> {
        let certs = parse_certs_pem(&self.cert_pem)?;
        let key = parse_private_key_pem(&self.key_pem)?;
        let provider = ring_crypto_provider();
        let mut cfg = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| RemoteError::Tls(format!("TLS protocol version config failed: {e}")))?
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(|e| RemoteError::Tls(format!("Invalid host TLS certificate/key: {e}")))?;
        // Match OpenWhisper's `SSL_CTX_set_num_tickets(ctx, 0)` (no TLS 1.3 session tickets).
        cfg.send_tls13_tickets = 0;
        cfg.max_early_data_size = 0;
        Ok(Arc::new(cfg))
    }

    /// Builds a `TlsAcceptor` for accepting incoming TLS connections.
    pub fn tls_acceptor(&self) -> Result<TlsAcceptor, RemoteError> {
        Ok(TlsAcceptor::from(self.server_config()?))
    }
}

/// Ensures `remote_engine_host_cert.pem` and `remote_engine_host_key.pem` exist under `data_root`.
/// Reuses valid existing files; regenerates if missing or unreadable.
pub fn ensure_host_identity(
    data_root: &Path,
    product: &str,
    hostname: &str,
) -> Result<HostIdentity, RemoteError> {
    let cert_path = data_root.join(HOST_CERT_FILE);
    let key_path = data_root.join(HOST_KEY_FILE);

    if cert_path.exists() && key_path.exists() {
        match (
            fs::read_to_string(&cert_path),
            fs::read_to_string(&key_path),
        ) {
            (Ok(cert_pem), Ok(key_pem)) => match HostIdentity::from_pem(cert_pem, key_pem) {
                Ok(id) => return Ok(id),
                Err(_) => {
                    warn!("Remote engine certificate is unreadable; creating a new one");
                }
            },
            _ => {
                warn!("Remote engine certificate is unreadable; creating a new one");
            }
        }
    }

    fs::create_dir_all(data_root)?;
    let identity = HostIdentity::generate(product, hostname)?;
    write_private_key_file(&key_path, &identity.key_pem)?;
    fs::write(&cert_path, &identity.cert_pem)?;
    info!("Created the remote engine host certificate");
    Ok(identity)
}

/// Returns the SHA-256 fingerprint of the host certificate in `data_root`, or `None` if missing
/// or unreadable.
#[must_use]
pub fn own_fingerprint(data_root: &Path) -> Option<String> {
    let cert_path = data_root.join(HOST_CERT_FILE);
    let cert_pem = fs::read_to_string(cert_path).ok()?;
    let certs = parse_certs_pem(&cert_pem).ok()?;
    let leaf = certs.first()?;
    Some(certificate_fingerprint(leaf.as_ref()))
}

/// Paths to the host certificate and private key inside `data_root`.
#[must_use]
pub fn host_identity_paths(data_root: &Path) -> (PathBuf, PathBuf) {
    (
        data_root.join(HOST_CERT_FILE),
        data_root.join(HOST_KEY_FILE),
    )
}

fn write_private_key_file(path: &Path, pem: &str) -> Result<(), RemoteError> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(pem.as_bytes())?;
    }
    #[cfg(not(unix))]
    {
        fs::write(path, pem)?;
    }
    Ok(())
}

fn parse_certs_pem(pem: &str) -> Result<Vec<CertificateDer<'static>>, RemoteError> {
    let mut reader = Cursor::new(pem.as_bytes());
    let certs: Result<Vec<_>, _> = rustls_pemfile::certs(&mut reader).collect();
    certs.map_err(|e| RemoteError::Tls(format!("Failed to parse certificate PEM: {e}")))
}

fn parse_private_key_pem(pem: &str) -> Result<PrivateKeyDer<'static>, RemoteError> {
    let mut reader = Cursor::new(pem.as_bytes());
    rustls_pemfile::private_key(&mut reader)
        .map_err(|e| RemoteError::Tls(format!("Failed to parse private key PEM: {e}")))?
        .ok_or_else(|| RemoteError::Tls("Private key PEM contains no key".to_owned()))
}

// ---------------------------------------------------------------------------
// Pinned / Capturing Certificate Verifier
// ---------------------------------------------------------------------------

/// Verification mode for remote engine TLS client connections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertPinMode {
    /// Captures the peer certificate SHA-256 fingerprint without checking a CA or pre-shared pin.
    /// Used strictly for `probe`, `pair`, and `pair_request` (SAS / MITM verified before secrets).
    CaptureOnly,
    /// Requires the peer certificate's DER SHA-256 fingerprint to match `expected_fingerprint`
    /// (64-char hex, case-insensitive, constant-time compare).
    Pinned(String),
}

/// Custom `rustls` `ServerCertVerifier` that verifies TLS handshake signatures via `ring` and
/// pins the peer's self-signed X.509 certificate by its DER SHA-256 fingerprint.
#[derive(Debug)]
pub struct PinnedCertVerifier {
    mode: CertPinMode,
    provider: Arc<CryptoProvider>,
    observed_fingerprint: Arc<Mutex<Option<String>>>,
}

impl PinnedCertVerifier {
    /// Creates a verifier in the given pinning mode.
    #[must_use]
    pub fn new(mode: CertPinMode) -> Self {
        Self {
            mode,
            provider: ring_crypto_provider(),
            observed_fingerprint: Arc::new(Mutex::new(None)),
        }
    }

    /// Returns the observed uppercase SHA-256 fingerprint captured during the TLS handshake.
    #[must_use]
    pub fn observed_fingerprint(&self) -> Option<String> {
        self.observed_fingerprint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl ServerCertVerifier for PinnedCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        let actual = certificate_fingerprint(end_entity.as_ref());
        *self
            .observed_fingerprint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(actual.clone());

        match &self.mode {
            CertPinMode::CaptureOnly => Ok(ServerCertVerified::assertion()),
            CertPinMode::Pinned(expected) => {
                let expected_upper = expected.to_ascii_uppercase();
                if constant_time_eq(actual.as_bytes(), expected_upper.as_bytes()) {
                    Ok(ServerCertVerified::assertion())
                } else {
                    Err(RustlsError::General(format!(
                        "certificate_pin_mismatch: expected {expected_upper}, got {actual}"
                    )))
                }
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Builds a `rustls::ClientConfig` paired with its [`PinnedCertVerifier`] handle.
pub fn build_client_tls_config(
    mode: CertPinMode,
) -> Result<(Arc<ClientConfig>, Arc<PinnedCertVerifier>), RemoteError> {
    let verifier = Arc::new(PinnedCertVerifier::new(mode));
    let provider = ring_crypto_provider();
    let cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| RemoteError::Tls(format!("TLS client protocol version config failed: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::clone(&verifier) as Arc<dyn ServerCertVerifier>)
        .with_no_client_auth();
    Ok((Arc::new(cfg), verifier))
}

/// Standard OpenWhisper WebSocket configuration (8 MiB max message/frame, no compression).
#[must_use]
pub fn ws_config() -> WebSocketConfig {
    let mut cfg = WebSocketConfig::default();
    cfg.max_message_size = Some(MAX_MESSAGE_BYTES);
    cfg.max_frame_size = Some(MAX_MESSAGE_BYTES);
    cfg.accept_unmasked_frames = false;
    cfg
}

/// Server-side TLS WebSocket stream type.
pub type ServerWsStream = WebSocketStream<ServerTlsStream<TcpStream>>;

/// Client-side TLS WebSocket stream type.
pub type ClientWsStream = WebSocketStream<ClientTlsStream<TcpStream>>;

/// Accepts an incoming TCP stream over TLS and upgrades it to a WebSocket only if the HTTP request
/// path equals [`ENGINE_PATH`]. Any other path receives HTTP 404 with exact body
/// `"Not an OpenWhisper remote engine endpoint\n"`.
pub async fn accept_tls_ws(
    acceptor: &TlsAcceptor,
    tcp: TcpStream,
    handshake_timeout: Duration,
) -> Result<ServerWsStream, RemoteError> {
    let tls = tokio::time::timeout(handshake_timeout, acceptor.accept(tcp))
        .await
        .map_err(|_| RemoteError::Timeout("TLS handshake timed out".to_owned()))?
        .map_err(|e| RemoteError::Tls(format!("TLS accept failed: {e}")))?;

    let path_check = |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
        // `req.uri().path()` strips any `?query` automatically.
        if req.uri().path() != ENGINE_PATH {
            let err_resp = http::Response::builder()
                .status(http::StatusCode::NOT_FOUND)
                .header(http::header::CONTENT_TYPE, "text/plain; charset=utf-8")
                .body(Some(NOT_FOUND_BODY.to_owned()))
                .expect("build 404 response");
            return Err(err_resp);
        }
        Ok(resp)
    };

    tokio::time::timeout(
        handshake_timeout,
        accept_hdr_async_with_config(tls, path_check, Some(ws_config())),
    )
    .await
    .map_err(|_| RemoteError::Timeout("WebSocket upgrade timed out".to_owned()))?
    .map_err(|e| RemoteError::WebSocket(e.to_string()))
}

/// Result of establishing a client TLS WebSocket connection.
pub struct ConnectedClientWs {
    pub stream: ClientWsStream,
    pub peer_fingerprint: String,
    pub peer_addr: Option<std::net::SocketAddr>,
}

/// Connects to a remote engine host over TLS + WebSocket with certificate pinning or capture.
pub async fn connect_tls_ws(
    host: &str,
    port: u16,
    path: &str,
    pin_mode: CertPinMode,
    connect_timeout: Duration,
    product: &str,
) -> Result<ConnectedClientWs, RemoteError> {
    connect_tls_ws_with_timeouts(
        host,
        port,
        path,
        pin_mode,
        connect_timeout,
        connect_timeout,
        product,
    )
    .await
}

/// Direct LAN discovery can skip unresponsive IPs quickly while giving an
/// accepted socket the normal time to negotiate TLS and WebSocket.
pub(crate) async fn connect_tls_ws_with_timeouts(
    host: &str,
    port: u16,
    path: &str,
    pin_mode: CertPinMode,
    tcp_timeout: Duration,
    handshake_timeout: Duration,
    product: &str,
) -> Result<ConnectedClientWs, RemoteError> {
    let where_str = format_address(host, port);
    let tcp = match tokio::time::timeout(tcp_timeout, TcpStream::connect((host, port))).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(err)) => {
            if err.kind() == std::io::ErrorKind::ConnectionRefused {
                return Err(RemoteError::Unreachable {
                    refused: true,
                    message: format!(
                        "Couldn't reach {where_str}: nothing there is accepting connections on that port. Check that the host is sharing its engine, on that port."
                    ),
                });
            }
            return Err(RemoteError::Unreachable {
                refused: false,
                message: format!(
                    "Couldn't reach {where_str}. Check that the host is on, sharing its engine, and allowed through its firewall."
                ),
            });
        }
        Err(_) => {
            return Err(RemoteError::Unreachable {
                refused: false,
                message: format!(
                    "Couldn't reach {where_str}. Check that the host is on, sharing its engine, and allowed through its firewall."
                ),
            });
        }
    };

    let peer_addr = tcp.peer_addr().ok();
    let _ = tcp.set_nodelay(true);

    let (tls_cfg, verifier) = build_client_tls_config(pin_mode.clone())?;
    let connector = TlsConnector::from(tls_cfg);

    // ServerName: parse IP or DNS, falling back to a synthetic DNS name since verification is
    // strictly by SHA-256 certificate pin rather than CA/SNI hostname.
    let server_name = ServerName::try_from(host.to_owned())
        .or_else(|_| ServerName::try_from("openwhisper.local".to_owned()))
        .map_err(|e| RemoteError::Tls(format!("Invalid server name: {e}")))?;

    let tls = match tokio::time::timeout(handshake_timeout, connector.connect(server_name, tcp))
        .await
    {
        Ok(Ok(s)) => s,
        Ok(Err(err)) => {
            let msg = err.to_string();
            if msg.contains("certificate_pin_mismatch") {
                return Err(RemoteError::CertificateMismatch(format!(
                    "{where_str} presented a different certificate than when this computer paired with it. If {product} was reinstalled there, pair again; otherwise something is intercepting the connection."
                )));
            }
            return Err(RemoteError::Unreachable {
                refused: false,
                message: format!(
                    "Couldn't reach {where_str}. Check that the host is on, sharing its engine, and allowed through its firewall."
                ),
            });
        }
        Err(_) => {
            return Err(RemoteError::Unreachable {
                refused: false,
                message: format!(
                    "Couldn't reach {where_str}. Check that the host is on, sharing its engine, and allowed through its firewall."
                ),
            });
        }
    };

    let peer_fingerprint = verifier
        .observed_fingerprint()
        .ok_or_else(|| RemoteError::Tls("Server presented no TLS certificate".to_owned()))?;

    let url = format!("wss://{}{}", format_address(host, port), path);
    let (ws, _resp) = match tokio::time::timeout(
        handshake_timeout,
        client_async_with_config(url, tls, Some(ws_config())),
    )
    .await
    {
        Ok(Ok(pair)) => pair,
        Ok(Err(tokio_tungstenite::tungstenite::Error::Http(resp))) => {
            let status = resp.status().as_u16();
            let body = resp
                .body()
                .as_deref()
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_default();
            return Err(RemoteError::HttpRejected {
                status,
                body,
                message: format!(
                    "{where_str} answered, but it isn't an {product} remote engine (HTTP {status})."
                ),
            });
        }
        Ok(Err(err)) => {
            return Err(RemoteError::WebSocket(format!(
                "{where_str} isn't an {product} remote engine. ({err})"
            )));
        }
        Err(_) => {
            return Err(RemoteError::Timeout(
                "The host didn't answer in time.".to_owned(),
            ));
        }
    };

    Ok(ConnectedClientWs {
        stream: ws,
        peer_fingerprint,
        peer_addr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_persist_and_reuse_host_identity() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(own_fingerprint(dir.path()).is_none());

        let id1 = ensure_host_identity(dir.path(), "OpenWhisper", "studio-pc").expect("generate");
        assert_eq!(id1.fingerprint.len(), 64);
        assert!(id1.cert_pem.contains("BEGIN CERTIFICATE"));
        assert!(id1.key_pem.contains("BEGIN PRIVATE KEY"));
        assert_eq!(own_fingerprint(dir.path()), Some(id1.fingerprint.clone()));

        // Reuses existing cert & key without regenerating.
        let id2 = ensure_host_identity(dir.path(), "OpenWhisper", "studio-pc").expect("reuse");
        assert_eq!(id1.fingerprint, id2.fingerprint);

        // Corrupting cert regenerates a new identity.
        fs::write(dir.path().join(HOST_CERT_FILE), "not a cert").unwrap();
        let id3 = ensure_host_identity(dir.path(), "OpenWhisper", "studio-pc").expect("regenerate");
        assert_ne!(id1.fingerprint, id3.fingerprint);
        assert!(id3.server_config().is_ok());
    }
}
