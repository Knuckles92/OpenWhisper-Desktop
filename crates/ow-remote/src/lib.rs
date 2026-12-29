//! Remote Engine pairing, TLS/pinned-cert WebSocket transport, UDP `OWHISPER?1` LAN discovery,
//! Tailscale peer parsing, `RemoteSpeechBackend`, manual record sync, and 15-minute read-only
//! peer history & host MCP session grants.
//!
//! 100% wire-compatible with Python OpenWhisper 2.8.92 while preserving the privacy and safety
//! contracts in `docs/port/differences.md` (`a17-*`, `a18-*`, `a20-host-mcp-read-only`,
//! `a20-peer-history-session`).

#![forbid(unsafe_code)]

pub mod activity;
pub mod ai_client;
pub mod ai_host;
pub mod backend;
pub mod client;
pub mod controls;
pub mod discovery;
pub mod file_decode;
pub mod history;
pub mod host;
pub mod host_folders;
mod host_moves;
pub mod invite;
pub mod invite_server;
pub mod lan_address;
pub mod mcp_session;
pub mod models;
pub mod nearby;
pub mod pairing;
pub mod qr;
pub mod reachability;
pub mod record_browser;
mod record_download;
pub mod record_files;
mod record_upload;
pub mod records;
pub mod routes;
pub use routes::HostRoutes;
pub mod stats;
mod stream;
pub mod tailscale;
pub mod tls;
pub mod walkthrough_records;
pub mod wire;

pub use activity::{
    ActivityClock, DEFAULT_MAX_EVENTS, FakeActivityClock, HostActivity, MAX_FAILURE_REASON_CHARS,
    SystemActivityClock, empty_snapshot,
};
pub use backend::{RemoteLinkStatus, RemoteSpeechBackend};
pub use client::{
    HistoryChannelClient, PairResult, ProbeResult, RemoteClient, RemoteConnectOptions,
    RemoteConnection,
};
pub use discovery::{
    DiscoveryHostInfo, DiscoveryResponder, FakeTailscaleCli, LanCard, LanHost, TailscaleCli,
    TailscalePeer, TailscalePeerIdentity, TailscaleStatus, allowed_sender, broadcast_targets,
    discover_hosts, encode_reply, is_tailscale_address, make_query, own_tailscale_device,
    parse_query, parse_reply, parse_tailscale_status, parse_tailscale_whois, sweep_addresses,
};
pub use history::{
    ClientHistoryStatus, FakeMonotonicClock, HistoryBroker, InMemoryHistorySource, MonotonicClock,
    PEER_HISTORY_MAX_DICTATIONS, PEER_HISTORY_TTL, PeerHistoryDictation, PeerHistoryMeetingMeta,
    PeerHistorySessionInfo, PeerHistorySessionStore, PeerHistorySource, SystemMonotonicClock,
};
pub use host::{RemoteHostConfig, RemoteHostRuntimeController, RemoteHostServer, UpdateHoldStatus};
pub use lan_address::{
    LanInterface, LanKind, LanLocalAddress, best_lan_address_from, classify_interface,
    discover_lan_ipv4_from, is_usable_ipv4, local_ipv4_addresses_from, prefix_length,
};
pub use mcp_session::{
    FakeMcpListener, McpListenerPort, McpSessionError, PEER_MCP_PORT, PEER_MCP_TTL,
    PeerMcpGrantInfo, PeerMcpSessionManager,
};
pub use ow_core::CoreError;
pub use pairing::{
    APPROVAL_TIMEOUT, ApprovalDecision, ApprovalPairingManager, ApprovalRefusal, ClientPairing,
    CodePairingManager, CodePairingStatus, CodeVerifyOutcome, DEFAULT_CODE_PAIRING_TTL,
    DeviceRegistry, PAIRING_ROUTES, PairedDevice, PendingApprovalRequest, RECORD_LOCATIONS,
    TOKEN_CREDENTIAL, clean_pairing_code, load_client_pairing, remember_host_addresses_for_pairing,
    rename_client_host_pairing, token_credential,
};
pub use reachability::{
    AddressClassification, LocalAddress, LocalAddressKind, NetworkCategory, NetworkProfile,
    ReachabilityNote, classify_address, host_notes, is_private_ip, is_tailscale_ip,
    parse_windows_profiles, settings_page,
};
pub use records::{
    BackupPauseGuard, BroughtBackRecord, HostRecordStore, InMemoryRecordKind, ManualRecordPayload,
    ManualRecordSync, RecordGate, RecordKindAdapter, RecordKindSummary, RecordRequestGuard,
    RecordsBusy, safe_kind, safe_name, safe_record_id, sha256_bytes,
};
pub use tls::{
    CertPinMode, HostIdentity, PinnedCertVerifier, ensure_host_identity, host_identity_paths,
    own_fingerprint,
};
pub use wire::{
    DEFAULT_PORT, ENGINE_PATH, HostEngineDescription, HostModelInfo, KEEPALIVE_INTERVAL_S,
    MAX_AUDIO_SECONDS, MAX_REPLY_BYTES, MAX_REQUEST_BYTES, NOT_FOUND_BODY, NOT_FOUND_TEXT,
    PRECISION_REFUSAL, PROTOCOL_VERSION, QUERY_MAGIC, REPLY_MAGIC, RequestFrame,
    certificate_fingerprint, clean_name, decode_audio, dumps_compact, dumps_default, encode_audio,
    engine_ws_url, format_address, format_sas, header_phrases, pack_audio_request,
    pack_payload_request, pack_request, pairing_commitment, pairing_sas, parse_address,
    payload_audio, short_fingerprint, token_digest, unpack_frame, unpack_request,
};

/// Unified error type for `ow-remote`.
#[derive(Debug, thiserror::Error)]
pub enum RemoteError {
    #[error("{0}")]
    Protocol(String),

    #[error("{0}")]
    InvalidInput(String),

    #[error("{0}")]
    Tls(String),

    #[error("{0}")]
    CertificateMismatch(String),

    #[error("{message}")]
    Unreachable { refused: bool, message: String },

    #[error("{message}")]
    HttpRejected {
        status: u16,
        body: String,
        message: String,
    },

    #[error("{0}")]
    WebSocket(String),

    #[error("{0}")]
    Timeout(String),

    #[error("{0}")]
    Unauthorized(String),

    #[error("{message}")]
    Busy {
        message: String,
        retry_after_ms: u64,
    },

    #[error("{message}")]
    Request {
        code: Option<String>,
        message: String,
        retry_after_ms: Option<u64>,
    },

    #[error("{message}")]
    ConnectionLost { sent: bool, message: String },

    #[error("{0}")]
    PairingCanceled(String),

    #[error("{message}")]
    PairingFailed {
        code: Option<String>,
        message: String,
    },

    #[error("{0}")]
    RecordsBusy(String),

    #[error("{0}")]
    NotFound(String),

    #[error("{0}")]
    HistoryUnavailable(String),

    #[error("{0}")]
    Discovery(String),

    #[error("Transcription canceled")]
    Canceled,

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}
