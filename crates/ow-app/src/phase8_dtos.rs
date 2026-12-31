//! Phase 8 Rust<->TS IPC Data Transfer Objects mirroring `ui/src/lib/ipc.ts` 1:1.
//!
//! Every struct uses `#[serde(rename_all = "camelCase")]` so serialized JSON keys match the
//! TypeScript interfaces in `ui/src/lib/ipc.ts` exactly without field mismatches.

use serde::{Deserialize, Serialize};

use crate::controller::{UiAppSettings, UiMeetingDetail};

// ---------------------------------------------------------------------------
// 1. P0 Aligned DTOs
// ---------------------------------------------------------------------------

/// Staged runtime component entry embedded in [`UpdateCheckOutcome`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct StagedComponentInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub requires_restart: bool,
}

/// Mirrors `UpdateCheckResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UpdateCheckOutcome {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub channel: String,
    pub source_configured: bool,
    pub release_notes: String,
    pub checked_at: String,
    pub download_url: Option<String>,
    pub sha256: Option<String>,
    pub package_kind: Option<ow_platform::updater::delivery::PackageKind>,
    pub setup_fallback: Option<UpdateSetupFallback>,
    pub staged_components: Vec<StagedComponentInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UpdateSetupFallback {
    pub download_url: String,
    pub sha256: String,
}

/// Mirrors `RemotePendingApproval` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RemotePendingApproval {
    pub request_id: String,
    pub client_name: String,
    pub client_address: String,
    pub sas_code: String,
    pub expires_at: String,
}

/// Mirrors `RemoteConnectedClient` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RemoteConnectedClient {
    pub id: String,
    pub name: String,
    pub address: String,
    pub connected_since: String,
    pub online: bool,
}

/// Mirrors `RemoteSessionGrant` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RemoteSessionGrant {
    pub active: bool,
    pub expires_at: Option<String>,
    pub read_only: bool,
    pub peer_id: Option<String>,
}

/// Mirrors `RemoteMcpGrant` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RemoteMcpGrant {
    pub active: bool,
    pub expires_at: Option<String>,
    pub read_only: bool,
    pub peer_id: Option<String>,
    pub port: u16,
    pub host_token: Option<String>,
}

/// Local Settings only. Keep peer lists and CLI diagnostics out of IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RemoteTailnetStatus {
    pub state: String,
    pub name: String,
    pub address: Option<String>,
    pub owner: Option<String>,
}

/// Approved host awaiting a local credential-store retry. Never carries the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RemotePairingSave {
    pub id: uuid::Uuid,
    pub host_name: String,
    pub address: String,
    pub fingerprint: String,
}

/// Mirrors `RemoteStatusInfo` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RemoteStatusSummary {
    #[serde(default)]
    pub pending_pairing_save: Option<RemotePairingSave>,
    pub paired_host_name: Option<String>,
    pub paired_host_address: Option<String>,
    #[serde(default)]
    pub paired_fingerprint: Option<String>,
    #[serde(default)]
    pub paired_scope: Option<String>,
    #[serde(default)]
    pub tailscale_fallback: Option<String>,
    #[serde(default)]
    pub link_engine: String,
    #[serde(default)]
    pub link_device: String,
    #[serde(default)]
    pub link_compute_type: String,
    #[serde(default)]
    pub link_gpu_name: String,
    #[serde(default)]
    pub link_gpu_memory_mib: u64,
    pub connected: bool,
    #[serde(default)]
    pub link_latency_ms: Option<u64>,
    #[serde(default)]
    pub link_beat: u64,
    #[serde(default)]
    pub link_activity: ow_remote::backend::RemoteActivity,
    #[serde(default)]
    pub retry_after_ms: Option<u64>,
    #[serde(default)]
    pub reconnecting: bool,
    pub via_tailscale: bool,
    pub host_mode_enabled: bool,
    #[serde(default)]
    pub shared_engine: Option<String>,
    pub host_bind_port: u16,
    pub host_fingerprint: Option<String>,
    pub active_pairing_code: Option<String>,
    pub active_pairing_code_expires_at: Option<String>,
    pub pending_approval: Option<RemotePendingApproval>,
    pub connected_clients: Vec<RemoteConnectedClient>,
    pub history_grant: RemoteSessionGrant,
    pub mcp_grant: RemoteMcpGrant,
}

/// Mirrors `RemotePairChallenge` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RemotePairChallenge {
    pub request_id: String,
    pub host_id: String,
    pub host_name: String,
    pub address: String,
    pub sas_code: String,
    pub fingerprint: String,
    pub expires_in_sec: u64,
    pub status: String,
}

/// Mirrors `DiagnosticsSummary` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct DiagnosticsSummary {
    pub version: String,
    pub platform: String,
    pub packaged: bool,
    pub data_root: String,
    pub db_size_mb: f64,
    pub database_open: bool,
    pub schema_version: i64,
    pub runtime_ready: bool,
    pub staged_restarts_pending: usize,
    pub credential_backend: String,
    pub credential_available: bool,
    pub installed_components: Vec<String>,
    pub pending_update_error: Option<String>,
    pub bootstrap_warnings: Vec<String>,
}

// ---------------------------------------------------------------------------
// 2.1 Stats, Mic Test, Hotkey Conflicts
// ---------------------------------------------------------------------------

/// Mirrors `AppUsageBreakdown` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiAppUsageBreakdown {
    pub app_name: String,
    pub words: i64,
    pub dictations: i64,
    pub percentage: f64,
}

/// Mirrors `MicTestStartResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct MicTestStartResult {
    pub active: bool,
    pub device_name: String,
}

/// Mirrors `MicTestStopResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct MicTestStopResult {
    pub stopped: bool,
}

/// Mirrors `HotkeyConflictItem` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HotkeyConflictItem {
    pub severity: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflicts_with: Option<String>,
}

/// Mirrors `HotkeyConflictResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HotkeyConflictResult {
    pub normalized: String,
    pub valid: bool,
    pub conflicts: Vec<HotkeyConflictItem>,
}

// ---------------------------------------------------------------------------
// 2.2 Automation Actions & Webhooks
// ---------------------------------------------------------------------------

pub use ow_automation::actions::desktop::DesktopAction as AutomationActionItem;

/// Mirrors `AutomationActionInput` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct AutomationActionInput {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub kind: String,
    pub target: String,
    #[serde(default)]
    pub voice_trigger: String,
    #[serde(default)]
    pub hotkey: Option<String>,
    #[serde(default = "default_true")]
    pub require_confirmation: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// Mirrors `TestAutomationActionResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct TestAutomationActionResult {
    pub ok: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    pub canceled: bool,
}

// ---------------------------------------------------------------------------
// 2.3 Remote Engine Pair Code & Record Transfers
// ---------------------------------------------------------------------------

/// Mirrors `RemotePairCodeResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RemotePairCodeResult {
    pub code: String,
    pub expires_at: String,
}

/// Mirrors `TransferRemoteRecordsResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct TransferRemoteRecordsResult {
    pub transferred: usize,
    pub busy: bool,
    pub message: String,
}

/// Mirrors `BringBackRemoteDictationsResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct BringBackRemoteDictationsResult {
    pub returned: usize,
    pub message: String,
}

// ---------------------------------------------------------------------------
// 2.4 Walkthrough Capture Region & Write-up Versions
// ---------------------------------------------------------------------------

/// Mirrors `CaptureRegion` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct CaptureRegionInput {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

pub use ow_walkthrough::desktop::UiWalkthroughWriteupVersion;

// ---------------------------------------------------------------------------
// 2.5 Meeting Controls, Export, Reports, Reruns, Q&A & Recovery
// ---------------------------------------------------------------------------

/// Mirrors `SetMeetingInsightsResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct SetMeetingInsightsResult {
    pub enabled: bool,
    pub message: String,
}

/// Mirrors `MeetingUpdatePatch.renameSpeaker` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct MeetingSpeakerRename {
    pub from: String,
    pub to: String,
}

/// Mirrors `MeetingUpdatePatch` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct MeetingUpdatePatch {
    pub reader_edit: Option<ow_meeting::state::reader::ReaderEdit>,
    pub title: Option<String>,
    pub add_live_note: Option<String>,
    pub meeting_brief: Option<String>,
    pub notes: Option<String>,
    pub rename_speaker: Option<MeetingSpeakerRename>,
    #[serde(default)]
    pub edit_line: Option<MeetingLineEdit>,
}

/// A change to one line of a finished meeting's transcript.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct MeetingLineEdit {
    pub id: String,
    pub text: Option<String>,
    /// The name of whoever said it, new or already in the meeting.
    pub speaker: Option<String>,
}

/// Mirrors `MeetingExportOutcome` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct MeetingExportOutcome {
    pub meeting_id: String,
    pub format: String,
    pub output_path: String,
    pub file_name: String,
    pub bytes_written: u64,
    pub content: Option<String>,
}

/// Mirrors `MeetingCustomReport` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct MeetingCustomReport {
    pub report_id: String,
    pub status: String,
    pub title: String,
    pub markdown: String,
}

/// Mirrors `RerunMeetingStepResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RerunMeetingStepResult {
    pub ok: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<UiMeetingDetail>,
}

/// Mirrors `MeetingQuestionAnswer` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct MeetingQuestionAnswer {
    pub answer: String,
    pub citations: Vec<String>,
}

/// Mirrors `RecoverableMeeting` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RecoverableMeeting {
    pub id: String,
    pub title: String,
    pub started_at: String,
    pub spool_path: String,
    pub audio_bytes: u64,
    #[serde(default)]
    pub unavailable: bool,
}

/// Mirrors `ResolveRecoverableMeetingResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ResolveRecoverableMeetingResult {
    pub ok: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<UiMeetingDetail>,
}

// ---------------------------------------------------------------------------
// 2.6 Personalize (Installed Agents) & Updater Apply
// ---------------------------------------------------------------------------

/// Mirrors `InstalledAgentInfo` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct InstalledAgentInfo {
    pub id: String,
    pub name: String,
    pub available: bool,
    pub signed_in: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub models: Vec<String>,
}

/// Mirrors `ApplyCleanupRunnerResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ApplyCleanupRunnerResult {
    pub applied: bool,
    pub requires_consent: bool,
    pub destination_label: String,
    pub settings: UiAppSettings,
}

/// Mirrors `DownloadAndApplyUpdateResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct DownloadAndApplyUpdateResult {
    pub started: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transaction_id: Option<String>,
    pub message: String,
}

const fn default_true() -> bool {
    true
}
