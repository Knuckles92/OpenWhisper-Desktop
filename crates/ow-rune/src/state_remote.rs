//! Domain-specific Remote Engine, Pairing, Host Dashboard, Host Models, Paired Records,
//! Record Transfer, Host Save Folders, Invites, Tailscale, and Host Stats UI state.

use ow_app::controller::UiHistoryEntry;
use ow_app::controller_host::{HostStatsInfo, RemoteInviteInfo, RemoteInvitePreview};
use ow_app::controller_paired_records::{PairedMeeting, PairedRecordList};
use ow_app::controller_storage::HostStorage;
use ow_app::phase8_dtos::{
    RemotePairChallenge, RemotePendingApproval, RemoteStatusSummary, RemoteTailnetStatus,
};
use ow_app::remote_ai::{RemoteJobInfo, RemoteJobsInfo};
use ow_core::host_records::HostedKind;
use ow_db::host_stats::HostStatsSummary;
use ow_remote::backend::RemoteActivity;
use ow_remote::controls::EngineControls;
use ow_remote::host_folders::HostFolderState;
use ow_remote::models::{Dependency, Model, ModelCatalog, ModelRequest};
use ow_remote::record_browser::PreviewAudio;
use rune::TextEdit;
use std::collections::BTreeMap;

/// Host Dashboard layout mode (mirrors `HostDashboard.tsx`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum HostViewMode {
    #[default]
    Flow,
    Deck,
    Map,
}

impl HostViewMode {
    pub const ALL: [(Self, &'static str); 3] = [
        (Self::Flow, "Signal flow"),
        (Self::Deck, "Bento deck"),
        (Self::Map, "Constellation"),
    ];
}

/// Active role tab inside `RemotePairModal`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PairModalTab {
    #[default]
    Client,
    Host,
}

/// Tone for a Host Dashboard activity log row.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HostActivityTone {
    Success,
    Danger,
    Accent,
    Muted,
    Purple,
    Warning,
}

/// One live event entry shown in the Host Dashboard activity timeline.
#[derive(Clone, Debug)]
pub struct HostActivityEvent {
    pub id: String,
    pub at_label: String,
    pub tone: HostActivityTone,
    pub text: String,
}

/// Snapshot of host-side `RemoteSettings` toggles synced off the UI thread.
#[derive(Clone, Debug)]
pub struct RemoteHostPrefs {
    pub loaded: bool,
    pub model_management: bool,
    pub text_cleanup: bool,
    pub fast_judgments: bool,
    pub walkthrough_writeup: bool,
    pub meeting_ai: bool,
    pub agent_ask: bool,
    pub keep_records: bool,
    pub tailscale_trust: bool,
    pub hide_stats_names: bool,
    pub host_port: u16,
    pub max_storage_gb: u32,
    pub max_client_storage_gb: u32,
}

impl Default for RemoteHostPrefs {
    fn default() -> Self {
        Self {
            loaded: false,
            model_management: false,
            text_cleanup: false,
            fast_judgments: false,
            walkthrough_writeup: false,
            meeting_ai: false,
            agent_ask: false,
            keep_records: false,
            tailscale_trust: false,
            hide_stats_names: false,
            host_port: 47821,
            max_storage_gb: 0,
            max_client_storage_gb: 0,
        }
    }
}

/// Incremental patch for host-side `RemoteSettings` committed off the UI thread.
#[derive(Clone, Debug, Default)]
pub struct RemoteHostPrefsPatch {
    pub model_management: Option<bool>,
    pub text_cleanup: Option<bool>,
    pub fast_judgments: Option<bool>,
    pub walkthrough_writeup: Option<bool>,
    pub meeting_ai: Option<bool>,
    pub agent_ask: Option<bool>,
    pub keep_records: Option<bool>,
    pub tailscale_trust: Option<bool>,
    pub hide_stats_names: Option<bool>,
    pub host_port: Option<u16>,
    pub max_storage_gb: Option<u32>,
    pub max_client_storage_gb: Option<u32>,
}

/// Active "Rename remote computer" modal metadata (text lives in `RemoteDeepState::rename_input`).
#[derive(Clone, Debug)]
pub struct RenameModalState {
    pub client_id: Option<String>,
    pub original_name: String,
    pub busy: bool,
    pub error: Option<String>,
}

/// Active "Edit host save folder" modal metadata (path lives in `RemoteDeepState::folder_path_input`).
#[derive(Clone, Debug)]
pub struct HostFolderEditorState {
    pub device_id: Option<String>,
    pub computer_name: String,
    pub reset: bool,
    pub affected_records: usize,
    pub affected_bytes: u64,
    pub busy: bool,
    pub error: Option<String>,
}

/// State for the Recover Host Records modal (`RecoverHostRecords.tsx`).
#[derive(Clone, Debug, Default)]
pub struct RecoverRecordsModalState {
    pub open: bool,
    pub owner_id: Option<String>,
    pub device_id: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
    pub notice: Option<String>,
}

/// One candidate local record available to copy to the paired host (`RecordTransfer.tsx`).
#[derive(Clone, Debug)]
pub struct TransferCandidateRow {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub date: String,
}

/// Confirmation modal payload before executing a host model download / runtime install / switch.
#[derive(Clone, Debug)]
pub struct HostModelConfirmAction {
    pub title: String,
    pub action_label: String,
    pub detail: String,
    pub op: HostModelConfirmOp,
}

#[derive(Clone, Debug)]
pub enum HostModelConfirmOp {
    DownloadModel {
        scope: String,
        family: String,
        model: String,
    },
    InstallRuntime {
        scope: String,
        family: String,
        model: String,
        device: String,
    },
    SelectModel {
        scope: String,
        family: String,
        model: String,
        device: Option<String>,
    },
}

impl HostModelConfirmOp {
    #[must_use]
    pub fn into_request(self) -> ModelRequest {
        match self {
            Self::DownloadModel {
                scope,
                family,
                model,
            } => ModelRequest::DownloadModel {
                scope,
                family,
                model,
            },
            Self::InstallRuntime {
                scope,
                family,
                model,
                device,
            } => ModelRequest::InstallRuntime {
                scope,
                family,
                model,
                device,
            },
            Self::SelectModel {
                scope,
                family,
                model,
                device,
            } => ModelRequest::SelectModel {
                scope,
                family,
                model,
                device,
            },
        }
    }
}

/// Full domain state for Remote Engine, Pairing, Host Dashboard, Host Models,
/// Paired Records, Record Transfer, Invites, Tailscale, Host Folders, and Host Stats.
pub struct RemoteDeepState {
    // Host dashboard & live link wire
    pub host_view: HostViewMode,
    pub host_events: Vec<HostActivityEvent>,
    pub link_activity: RemoteActivity,
    pub link_pulse_phase: f32,
    pub link_was_connected: bool,
    pub link_last_beat: u64,
    pub link_beat_anim: f32,
    pub link_last_replies: u64,
    pub link_reply_anim: f32,
    pub retry_remaining_secs: f32,
    pub host_busy: bool,
    pub host_mcp_busy: bool,

    // RemotePairModal & Pairing flow
    pub pair_modal_tab: PairModalTab,
    pub pair_busy: bool,
    pub pair_challenge: Option<RemotePairChallenge>,
    pub pair_error: Option<String>,
    pub pair_save_busy: bool,
    pub pair_save_error: Option<String>,
    pub live_pending_approval: Option<RemotePendingApproval>,
    pub scan_message: Option<String>,
    pub session_duration_mins: u32,
    pub mcp_grant_modal_peer: Option<String>,
    pub forget_host_confirm: bool,
    pub revoke_client_confirm: Option<(String, String)>,

    // Rename modal
    pub rename_modal: Option<RenameModalState>,
    pub rename_input: TextEdit,

    // Invites & Tailscale
    pub invite: Option<RemoteInviteInfo>,
    pub invite_busy: bool,
    pub invite_paste_input: TextEdit,
    pub invite_preview: Option<(String, RemoteInvitePreview)>,
    pub invite_accept_busy: bool,
    pub tailnet: Option<RemoteTailnetStatus>,
    pub tailnet_loading: bool,

    // Host sharing permissions & port/storage limits
    pub host_prefs: RemoteHostPrefs,
    pub host_port_input: TextEdit,
    pub host_max_gb_input: TextEdit,
    pub host_client_gb_input: TextEdit,
    pub host_connection_expanded: bool,
    pub host_storage_expanded: bool,

    // Remote Routes & Jobs
    pub remote_jobs: Option<RemoteJobsInfo>,
    pub jobs_checking: bool,
    pub jobs_busy: bool,
    pub jobs_error: Option<String>,

    // Paired Engine Controls & Host Models
    pub engine_controls: Option<EngineControls>,
    pub engine_controls_busy: bool,
    pub engine_controls_error: Option<String>,
    pub host_models_open: bool,
    pub model_catalog: Option<ModelCatalog>,
    pub model_catalog_busy: bool,
    pub model_catalog_error: Option<String>,
    pub model_group_by_engine: bool,
    pub model_filter: String,
    pub model_status_filter: String,
    pub model_search: TextEdit,
    pub model_expanded: Option<String>,
    pub model_device_choice: BTreeMap<String, String>,
    pub model_confirm: Option<HostModelConfirmAction>,

    // Peer History, Paired Records & Record Transfer
    pub peer_history: Vec<UiHistoryEntry>,
    pub peer_history_loading: bool,
    pub paired_records_kind: HostedKind,
    pub paired_records_query: TextEdit,
    pub paired_records: Option<PairedRecordList>,
    pub paired_records_loading: bool,
    pub paired_records_error: Option<String>,
    pub viewing_paired_meeting: Option<PairedMeeting>,
    pub paired_meeting_loading: bool,
    pub active_paired_audio: Option<PreviewAudio>,
    pub transfer_open_kind: Option<String>,
    pub transfer_offset: usize,
    pub transfer_candidates: Option<Vec<TransferCandidateRow>>,
    pub transfer_selected: Vec<String>,
    pub transfer_include_audio: bool,
    pub transfer_busy: bool,
    pub transfer_message: Option<String>,

    // Host Storage, Save Folders, Recovery & Stats
    pub host_folders: Option<HostFolderState>,
    pub host_folders_loading: bool,
    pub host_storage: Option<Vec<HostStorage>>,
    pub host_storage_loading: bool,
    pub host_storage_error: Option<String>,
    pub folder_editor: Option<HostFolderEditorState>,
    pub folder_path_input: TextEdit,
    pub recover_modal: RecoverRecordsModalState,
    pub delete_storage_confirm: Option<(String, String, usize)>,
    pub host_stats: Option<HostStatsInfo>,
    pub host_stats_loading: bool,
    pub reset_host_stats_confirm: bool,
    pub paired_host_stats: Option<HostStatsSummary>,
    pub paired_host_stats_loading: bool,
    pub paired_host_stats_error: Option<String>,
    pub paired_host_stats_open: bool,
    pub host_stats_period: String,
    pub host_telemetry: Option<ow_app::controller_host::HostTelemetry>,
    pub host_clean_temp_busy: bool,
    pub host_models_poll_accum: f32,
}

impl Default for RemoteDeepState {
    fn default() -> Self {
        Self {
            host_view: HostViewMode::Flow,
            host_events: Vec::new(),
            link_activity: RemoteActivity::default(),
            link_pulse_phase: 0.0,
            link_was_connected: false,
            link_last_beat: 0,
            link_beat_anim: 0.0,
            link_last_replies: 0,
            link_reply_anim: 0.0,
            retry_remaining_secs: 0.0,
            host_busy: false,
            host_mcp_busy: false,
            pair_modal_tab: PairModalTab::Client,
            pair_busy: false,
            pair_challenge: None,
            pair_error: None,
            pair_save_busy: false,
            pair_save_error: None,
            live_pending_approval: None,
            scan_message: None,
            session_duration_mins: 15,
            mcp_grant_modal_peer: None,
            forget_host_confirm: false,
            revoke_client_confirm: None,
            rename_modal: None,
            rename_input: TextEdit::new(""),
            invite: None,
            invite_busy: false,
            invite_paste_input: TextEdit::new(""),
            invite_preview: None,
            invite_accept_busy: false,
            tailnet: None,
            tailnet_loading: false,
            host_prefs: RemoteHostPrefs::default(),
            host_port_input: TextEdit::new("47821"),
            host_max_gb_input: TextEdit::new("0"),
            host_client_gb_input: TextEdit::new("0"),
            host_connection_expanded: false,
            host_storage_expanded: false,
            remote_jobs: None,
            jobs_checking: false,
            jobs_busy: false,
            jobs_error: None,
            engine_controls: None,
            engine_controls_busy: false,
            engine_controls_error: None,
            host_models_open: false,
            model_catalog: None,
            model_catalog_busy: false,
            model_catalog_error: None,
            model_group_by_engine: false,
            model_filter: "all".into(),
            model_status_filter: "all".into(),
            model_search: TextEdit::new(""),
            model_expanded: None,
            model_device_choice: BTreeMap::new(),
            model_confirm: None,
            peer_history: Vec::new(),
            peer_history_loading: false,
            paired_records_kind: HostedKind::Dictation,
            paired_records_query: TextEdit::new(""),
            paired_records: None,
            paired_records_loading: false,
            paired_records_error: None,
            viewing_paired_meeting: None,
            paired_meeting_loading: false,
            active_paired_audio: None,
            transfer_open_kind: None,
            transfer_offset: 0,
            transfer_candidates: None,
            transfer_selected: Vec::new(),
            transfer_include_audio: false,
            transfer_busy: false,
            transfer_message: None,
            host_folders: None,
            host_folders_loading: false,
            host_storage: None,
            host_storage_loading: false,
            host_storage_error: None,
            folder_editor: None,
            folder_path_input: TextEdit::new(""),
            recover_modal: RecoverRecordsModalState::default(),
            delete_storage_confirm: None,
            host_stats: None,
            host_stats_loading: false,
            reset_host_stats_confirm: false,
            paired_host_stats: None,
            paired_host_stats_loading: false,
            paired_host_stats_error: None,
            paired_host_stats_open: false,
            host_stats_period: "week".into(),
            host_telemetry: None,
            host_clean_temp_busy: false,
            host_models_poll_accum: 0.0,
        }
    }
}

impl RemoteDeepState {
    pub fn sync_remote_status(&mut self, next: &RemoteStatusSummary) {
        self.live_pending_approval = next.pending_approval.clone();
        self.sync_remote_activity(next.link_activity, next.connected);
        if next.connected {
            if self.link_was_connected
                && next.link_beat > self.link_last_beat
                && !next.link_activity.busy
            {
                self.link_beat_anim = 1.0;
            }
            self.link_last_beat = next.link_beat;
            self.retry_remaining_secs = 0.0;
        } else {
            self.link_last_beat = next.link_beat;
            self.link_beat_anim = 0.0;
            self.link_reply_anim = 0.0;
            self.retry_remaining_secs = next
                .retry_after_ms
                .map_or(0.0, |ms| (ms as f32 / 1000.0).max(0.0));
        }
        self.link_was_connected = next.connected;
    }

    pub fn sync_remote_activity(&mut self, activity: RemoteActivity, connected: bool) {
        if connected && self.link_was_connected && activity.replies > self.link_last_replies {
            self.link_reply_anim = 1.0;
        }
        self.link_last_replies = activity.replies;
        self.link_activity = activity;
    }

    pub fn push_host_event(&mut self, tone: HostActivityTone, text: impl Into<String>) {
        let now = chrono::Local::now();
        let id = format!("ev-{}-{}", now.timestamp_millis(), self.host_events.len());
        let at_label = now.format("%H:%M").to_string();
        self.host_events.insert(
            0,
            HostActivityEvent {
                id,
                at_label,
                tone,
                text: text.into(),
            },
        );
        self.host_events.truncate(16);
    }

    pub fn clear_paired_host_caches(&mut self) {
        self.remote_jobs = None;
        self.jobs_error = None;
        self.engine_controls = None;
        self.engine_controls_error = None;
        self.model_catalog = None;
        self.model_catalog_error = None;
        self.host_models_open = false;
        self.peer_history.clear();
        self.paired_records = None;
        self.paired_records_error = None;
        self.viewing_paired_meeting = None;
        self.active_paired_audio = None;
        self.transfer_open_kind = None;
        self.transfer_candidates = None;
        self.transfer_selected.clear();
        self.transfer_message = None;
        self.paired_host_stats = None;
        self.paired_host_stats_error = None;
        self.paired_host_stats_open = false;
        self.forget_host_confirm = false;
    }

    pub fn sync_host_prefs_inputs(&mut self) {
        self.host_port_input = TextEdit::new(self.host_prefs.host_port.to_string());
        self.host_max_gb_input = TextEdit::new(self.host_prefs.max_storage_gb.to_string());
        self.host_client_gb_input =
            TextEdit::new(self.host_prefs.max_client_storage_gb.to_string());
    }
}

// ---------------------------------------------------------------------------
// Shared Pure Formatters & Domain Helpers (mirrors ui/src/lib/remoteJobs.ts & hostModelState.ts)
// ---------------------------------------------------------------------------

#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[must_use]
pub fn format_hours(seconds: f64) -> String {
    let secs = seconds.max(0.0).round() as u64;
    if secs < 60 {
        format!("{secs} s")
    } else if secs < 3600 {
        format!("{} min", secs / 60)
    } else {
        format!("{:.1} hr", seconds / 3600.0)
    }
}

#[must_use]
pub fn format_remaining_iso(expires_at: Option<&str>) -> String {
    let Some(raw) = expires_at.filter(|s| !s.trim().is_empty()) else {
        return "Inactive".into();
    };
    let Ok(exp) = chrono::DateTime::parse_from_rfc3339(raw) else {
        return raw.to_string();
    };
    let now = chrono::Utc::now();
    let diff = exp.signed_duration_since(now).num_seconds();
    if diff <= 0 {
        return "Expired".into();
    }
    let m = diff / 60;
    let s = diff % 60;
    format!("{m}:{s:02} left")
}

#[must_use]
pub fn format_short_fingerprint(fp: &str) -> String {
    let clean: String = fp
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(20)
        .collect();
    clean
        .as_bytes()
        .chunks(4)
        .filter_map(|c| std::str::from_utf8(c).ok())
        .collect::<Vec<_>>()
        .join("-")
}

#[must_use]
pub fn format_sas_spaced(code: &str) -> String {
    let digits: String = code.chars().filter(char::is_ascii_digit).collect();
    if digits.len() == 6 {
        format!("{} {}", &digits[..3], &digits[3..])
    } else {
        code.to_string()
    }
}

#[must_use]
pub fn host_service_label(key: &str) -> &'static str {
    match key {
        "transcribe" => "Dictation",
        "text_cleanup" => "AI Cleanup",
        "fast_judge" => "Fast Judgments",
        "file_decode" => "File Transcription",
        "meeting_ai" => "Meeting AI",
        "meeting" => "Meeting Speech",
        "walkthrough" => "Walkthrough Write-up",
        "agent_ask" => "Agent Ask",
        "record_stored" => "Stored Record",
        _ => "Host Work",
    }
}

#[must_use]
pub fn device_display_name(device: &str) -> String {
    match device.to_ascii_lowercase().as_str() {
        "auto" => "Auto".into(),
        "cuda" => "GPU (CUDA / Vulkan)".into(),
        "vulkan" => "GPU (Vulkan)".into(),
        "metal" | "mps" => "GPU (Metal)".into(),
        "cpu" => "CPU".into(),
        "" => "Not reported".into(),
        other => other.to_ascii_uppercase(),
    }
}

#[must_use]
pub fn family_display_name(family: &str) -> &'static str {
    match family {
        "parakeet" | "parakeet_unified" | "canary" | "nemo" => "NVIDIA NeMo",
        "local_whisper" | "whisper" => "Whisper",
        "qwen_asr" => "Qwen / Fourier",
        "cohere_transcribe" => "Cohere Transcribe",
        "moonshine" => "Moonshine",
        _ => "Speech Model",
    }
}

#[must_use]
pub fn engine_display_name(catalog: &ModelCatalog, model: &Model) -> String {
    match catalog
        .engine_by_backend
        .get(&model.family)
        .map(String::as_str)
    {
        Some("nemo_speech") => "NeMo-Speech".into(),
        Some("transcribe_cpp") => "transcribe.cpp".into(),
        Some("faster_whisper") => "faster-whisper".into(),
        Some("mlx") => "MLX".into(),
        Some("pytorch") => "PyTorch".into(),
        Some("moonshine") => "Moonshine".into(),
        Some(other) => other.to_string(),
        None => family_display_name(&model.family).into(),
    }
}

#[must_use]
pub fn dependency_state_label(dep: &Dependency) -> &'static str {
    if dep.update_required {
        "Update needed"
    } else if dep.update_available {
        "Update available"
    } else if dep.ready {
        "Ready"
    } else if dep.installable {
        "Setup needed"
    } else {
        "Unavailable"
    }
}

/// Evaluated state for one model entry in `ModelCatalog` (mirrors `hostModelState.ts`).
pub struct EvaluatedHostModel<'a> {
    pub dep: Option<&'a Dependency>,
    pub active: bool,
    pub ready: bool,
    pub can_download: bool,
    pub can_install: bool,
    pub can_use: bool,
}

#[must_use]
pub fn evaluate_host_model<'a>(
    catalog: &'a ModelCatalog,
    model: &'a Model,
    preferred: Option<&str>,
) -> EvaluatedHostModel<'a> {
    let live = catalog.engine.device.to_ascii_lowercase();
    let matches_live = |device: &str| {
        live.is_empty()
            || device.eq_ignore_ascii_case(&live)
            || (matches!(device, "auto" | "cuda")
                && matches!(live.as_str(), "vulkan" | "cuda" | "metal" | "gpu" | "mps"))
    };
    let same_backend = catalog.engine.available && catalog.engine.family == model.family;
    let dep = preferred
        .and_then(|p| model.dependencies.iter().find(|d| d.device == p))
        .or_else(|| {
            model
                .dependencies
                .iter()
                .find(|d| d.device == model.selected_device)
        })
        .or_else(|| {
            if same_backend && !live.is_empty() {
                model.dependencies.iter().find(|d| matches_live(&d.device))
            } else {
                None
            }
        })
        .or_else(|| {
            model
                .dependencies
                .iter()
                .rev()
                .find(|d| d.ready || d.update_required)
        })
        .or_else(|| model.dependencies.first());

    let active = same_backend
        && !catalog.engine_loading
        && catalog.engine.model == model.model
        && dep.is_none_or(|d| !catalog.can_install_runtime || matches_live(&d.device));
    let ready = dep.map_or(model.runtime_ready, |d| d.ready);
    EvaluatedHostModel {
        dep,
        active,
        ready,
        can_download: !model.cached && catalog.download.state != "downloading",
        can_install: dep.is_some_and(|d| d.installable)
            && catalog.can_install_runtime
            && catalog.installation.state != "installing",
        can_use: !active && !catalog.engine_loading && model.cached && ready && catalog.can_select,
    }
}

/// Merge a local route commit into previously fetched host offers (mirrors `mergeRemoteJobs`).
#[must_use]
pub fn merge_remote_jobs(old: Option<RemoteJobsInfo>, next: RemoteJobsInfo) -> RemoteJobsInfo {
    let Some(prev) = old else {
        return next;
    };
    if next.offers_checked || prev.fingerprint != next.fingerprint {
        return next;
    }
    let jobs = next
        .jobs
        .into_iter()
        .map(|job| {
            let known = prev.jobs.iter().find(|p| p.id == job.id);
            RemoteJobInfo {
                offered: known.is_some_and(|k| k.offered),
                with: known.map(|k| k.with.clone()).unwrap_or_default(),
                available: known.and_then(|k| k.available),
                ..job
            }
        })
        .collect();
    RemoteJobsInfo {
        problem: next.problem.or(prev.problem),
        jobs,
        meeting_routed: next.meeting_routed,
        meeting_on_host: next.meeting_on_host,
        local_meeting_model: next.local_meeting_model,
        ..prev
    }
}

#[must_use]
pub fn job_warning(job: &RemoteJobInfo, state: &RemoteJobsInfo, host: &str) -> Option<String> {
    if state.problem.is_some() || !state.offers_checked {
        return None;
    }
    if job.on_host && !job.offered {
        return Some(format!("{host} no longer offers this"));
    }
    if job.id == ow_core::host_jobs::HostJob::MeetingAi && job.on_host {
        if state.meeting_routed.notes && !state.meeting_offered.notes {
            return Some(format!("{host} no longer offers meeting notes"));
        }
        if state.meeting_routed.speakers && !state.meeting_offered.speakers {
            return Some(format!("{host} no longer offers speaker ID"));
        }
    }
    if job.offered && job.available == Some(false) {
        return Some(format!("Provider unavailable on {host}"));
    }
    None
}

/// Parsed QR code geometry from `ow_remote::qr::svg` for GPU canvas rendering.
#[derive(Clone, Debug)]
pub struct QrSvgRuns {
    pub side: f32,
    pub runs: Vec<[f32; 3]>,
}

/// Parse `ow_remote::qr::svg`'s exact `viewBox` and `M<x> <y>h<w>v1h-<w>z` runs
/// into `(side_modules, Vec<[x, y, run_width]>)` for crisp GPU canvas rendering.
#[must_use]
pub fn parse_qr_svg_runs(svg: &str) -> Option<QrSvgRuns> {
    let vb_idx = svg.find("viewBox=\"0 0 ")?;
    let rest = &svg[vb_idx + 13..];
    let side_str = rest.split_whitespace().next()?;
    let side: f32 = side_str.parse().ok()?;
    if side <= 0.0 {
        return None;
    }
    let d_idx = svg.find("d=\"")?;
    let d_rest = &svg[d_idx + 3..];
    let d_end = d_rest.find('"')?;
    let path = &d_rest[..d_end];
    let mut runs = Vec::new();
    for seg in path.split('M').skip(1) {
        let Some((xy, after_h)) = seg.split_once('h') else {
            continue;
        };
        let mut coords = xy.split_whitespace();
        let Ok(x) = coords.next().unwrap_or_default().parse::<f32>() else {
            continue;
        };
        let Ok(y) = coords.next().unwrap_or_default().parse::<f32>() else {
            continue;
        };
        let w_str = after_h.split('v').next().unwrap_or_default();
        let Ok(w) = w_str.parse::<f32>() else {
            continue;
        };
        if w > 0.0 {
            runs.push([x, y, w]);
        }
    }
    Some(QrSvgRuns { side, runs })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_svg_parser_reads_real_ow_remote_qr() {
        let svg = ow_remote::qr::svg("http://192.168.1.20:47822/join/abc").expect("qr svg");
        let parsed = parse_qr_svg_runs(&svg).expect("parsed runs");
        assert!(parsed.side >= 29.0);
        assert!(!parsed.runs.is_empty());
        assert!(
            parsed
                .runs
                .iter()
                .all(|&[x, y, w]| x >= 4.0 && y >= 4.0 && w >= 1.0)
        );
    }

    #[test]
    fn formatters_cover_bytes_hours_sas_and_fingerprints() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_hours(45.0), "45 s");
        assert_eq!(format_hours(600.0), "10 min");
        assert_eq!(format_hours(5400.0), "1.5 hr");
        assert_eq!(format_sas_spaced("123456"), "123 456");
        assert_eq!(
            format_short_fingerprint("abcdef1234567890abcd9999"),
            "abcd-ef12-3456-7890-abcd"
        );
    }
}
