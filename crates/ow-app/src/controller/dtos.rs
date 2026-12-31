//! Types the desktop UI sends and receives.

use super::*;

/// Mirrors `OverlayLabelPartsConfig` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiOverlayLabelParts {
    pub dot: bool,
    pub status: bool,
    pub timer: bool,
}

/// Mirrors `AppSettings` in `ui/src/lib/ipc.ts` 1:1 (camelCase).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiAppSettings {
    // General
    pub auto_paste: bool,
    pub copy_to_clipboard: bool,
    pub restore_clipboard: bool,
    pub minimize_to_tray: bool,
    pub launch_at_login: bool,
    pub retention_mode: String,
    pub retention_max_count: u32,
    pub retention_max_mb: u32,

    // Audio & Mic
    pub audio_input_device_id: Option<String>,
    pub audio_input_priority: Vec<String>,
    pub echo_cancellation: bool,
    pub noise_suppression: bool,
    pub vad_enabled: bool,

    // Speech Engine & Models
    pub selected_backend: String,
    pub selected_model_id: String,
    pub speech_endpoint_id: String,
    pub speech_destination: String,
    pub speech_service_name: String,
    pub speech_service_local: bool,
    pub compute_device: String,
    pub language: String,
    pub engine_language: String,
    pub language_options: Vec<String>,
    pub dictation_languages: Vec<String>,
    pub active_language: String,
    pub streaming_enabled: bool,
    pub hf_access_policy: String,

    // Hotkeys & Profiles
    pub record_toggle_hotkey: String,
    pub global_hotkeys_enabled: bool,
    pub hands_free_latch: bool,
    pub cancel_hotkey: String,
    pub toggle_hotkey: String,
    pub minimize_tray_hotkey: String,
    pub scratchpad_hotkey: String,
    pub route_by_voice_hotkey: String,
    pub paste_original_hotkey: String,
    pub switch_language_hotkey: String,
    pub screenshot_hotkey: String,
    pub record_mode: String,
    pub meeting_toggle_hotkey: String,
    pub walkthrough_hotkey: String,
    pub paste_walkthrough_hotkey: String,
    pub command_mode_hotkey: String,

    // Overlays & Appearance
    pub theme_mode: String,
    pub accent_color: String,
    pub accent_pinned: bool,
    pub font_scale: u16,
    pub last_tab_index: u8,
    pub desktop_mode: ow_core::window_layout::DesktopMode,
    pub host_view: Option<ow_core::window_layout::HostView>,
    pub scratchpad_always_on_top: bool,
    pub guided_setup_state: ow_core::window_layout::GuidedSetup,
    pub whats_new_seen: String,
    pub macos_accessibility_intro_seen: bool,
    pub macos_accessibility_granted: Option<bool>,
    pub macos_signing_notice_seen: bool,
    pub update_restart_prompt_enabled: bool,
    pub walkthrough_intro_seen: bool,
    pub walkthrough_closed: String,
    pub meeting_mode_notice: Option<ow_core::settings::MeetingModeNotice>,
    pub overlay_look: String,
    pub overlay_visible_look: String,
    pub overlay_show_labels: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlay_label_parts: Option<UiOverlayLabelParts>,
    pub preview_layout: String,
    pub preview_font_size_pt: u16,

    // AI & Cleanup
    pub cleanup_enabled: bool,
    pub cleanup_level: String,
    pub cleanup_preset: String,
    pub cleanup_provider: String,
    pub cleanup_model: String,
    pub cleanup_endpoint_provider: String,
    pub cleanup_installed_agent_id: Option<String>,
    pub cleanup_model_memory: BTreeMap<String, String>,
    pub cleanup_model_sort: String,
    pub cleanup_agent_offer_pending: bool,
    pub cleanup_custom_prompt: String,

    // Meetings
    #[serde(default)]
    pub meeting_setup_complete: bool,
    #[serde(default)]
    pub meeting_mode_intro_seen: bool,
    pub meeting_separate_engine: bool,
    pub meeting_resolved_model: String,
    pub meeting_auto_notes: bool,
    pub meeting_insights_enabled: bool,
    pub meeting_past_recall_enabled: bool,
    pub meeting_dashboard_bind: String,
    pub meeting_dashboard_port: u16,
    pub meeting_builtin_available: bool,
    pub meeting_llm_provider: String,
    pub meeting_llm_model: String,
    pub meeting_model_memory: BTreeMap<String, String>,

    // Walkthroughs
    pub walkthrough_default_export: String,
    pub walkthrough_ai_writeup: bool,

    // Automation & MCP
    pub mcp_session_active: bool,
    pub mcp_port: u16,
    pub mcp_allow_write_tools: bool,

    // Remote Engine
    pub remote_paired_host: Option<String>,
    pub remote_host_address: String,
    pub remote_connected: bool,

    // Updates
    pub check_for_updates: bool,
    pub notify_updates: bool,
    pub beta_channel: bool,
    pub developer_mode: bool,
}

// An omitted device leaves the preference intact. JSON null clears it.
fn deserialize_device_choice<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

/// Partial patch mirroring `Partial<AppSettings>` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiAppSettingsPatch {
    pub auto_paste: Option<bool>,
    pub copy_to_clipboard: Option<bool>,
    pub restore_clipboard: Option<bool>,
    pub minimize_to_tray: Option<bool>,
    pub launch_at_login: Option<bool>,
    pub retention_mode: Option<String>,
    pub retention_max_count: Option<u32>,
    pub retention_max_mb: Option<u32>,

    #[serde(
        default,
        deserialize_with = "deserialize_device_choice",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "bindings", specta(type = Option<String>))]
    pub audio_input_device_id: Option<Option<String>>,
    pub audio_input_priority: Option<Vec<String>>,
    pub echo_cancellation: Option<bool>,
    pub noise_suppression: Option<bool>,
    pub vad_enabled: Option<bool>,

    pub selected_backend: Option<String>,
    pub selected_model_id: Option<String>,
    pub speech_endpoint_id: Option<String>,
    pub speech_server: Option<ow_core::speech_endpoints::SpeechServerEdit>,
    pub compute_device: Option<String>,
    pub language: Option<String>,
    pub dictation_languages: Option<Vec<String>>,
    pub add_dictation_language: Option<String>,
    pub active_language: Option<String>,
    pub streaming_enabled: Option<bool>,
    pub hf_access_policy: Option<String>,

    pub record_toggle_hotkey: Option<String>,
    pub global_hotkeys_enabled: Option<bool>,
    pub hands_free_latch: Option<bool>,
    pub cancel_hotkey: Option<String>,
    pub toggle_hotkey: Option<String>,
    pub minimize_tray_hotkey: Option<String>,
    pub scratchpad_hotkey: Option<String>,
    pub route_by_voice_hotkey: Option<String>,
    pub paste_original_hotkey: Option<String>,
    pub switch_language_hotkey: Option<String>,
    pub screenshot_hotkey: Option<String>,
    pub record_mode: Option<String>,
    pub meeting_toggle_hotkey: Option<String>,
    pub walkthrough_hotkey: Option<String>,
    pub paste_walkthrough_hotkey: Option<String>,
    pub command_mode_hotkey: Option<String>,

    pub theme_mode: Option<String>,
    pub accent_color: Option<String>,
    pub font_scale: Option<u16>,
    pub last_tab_index: Option<u8>,
    pub desktop_mode: Option<ow_core::window_layout::DesktopMode>,
    pub host_view: Option<ow_core::window_layout::HostView>,
    pub scratchpad_always_on_top: Option<bool>,
    pub guided_setup_state: Option<ow_core::window_layout::GuidedSetup>,
    pub whats_new_seen: Option<String>,
    pub macos_accessibility_intro_seen: Option<bool>,
    pub macos_accessibility_granted: Option<bool>,
    pub macos_signing_notice_seen: Option<bool>,
    pub update_restart_prompt_enabled: Option<bool>,
    pub walkthrough_intro_seen: Option<bool>,
    pub walkthrough_closed: Option<String>,
    pub acknowledge_meeting_mode: Option<ow_core::settings::MeetingModeNotice>,
    pub overlay_look: Option<String>,
    pub overlay_show_labels: Option<bool>,
    pub overlay_label_parts: Option<UiOverlayLabelParts>,
    pub preview_layout: Option<String>,
    pub preview_font_size_pt: Option<u16>,

    pub cleanup_enabled: Option<bool>,
    pub cleanup_level: Option<String>,
    pub cleanup_provider: Option<String>,
    pub cleanup_model: Option<String>,
    pub cleanup_model_sort: Option<String>,
    pub cleanup_agent_offer_answered: Option<bool>,
    pub cleanup_custom_prompt: Option<String>,

    pub meeting_mode_intro_seen: Option<bool>,
    pub meeting_separate_engine: Option<bool>,
    pub meeting_auto_notes: Option<bool>,
    pub meeting_insights_enabled: Option<bool>,
    pub meeting_past_recall_enabled: Option<bool>,
    pub meeting_dashboard_bind: Option<String>,
    pub meeting_dashboard_port: Option<u16>,
    pub meeting_llm_provider: Option<String>,
    pub meeting_llm_model: Option<String>,

    pub walkthrough_default_export: Option<String>,
    pub walkthrough_ai_writeup: Option<bool>,

    pub mcp_session_active: Option<bool>,
    pub mcp_port: Option<u16>,
    pub mcp_allow_write_tools: Option<bool>,

    pub remote_paired_host: Option<Option<String>>,
    pub remote_host_address: Option<String>,
    pub remote_connected: Option<bool>,

    pub check_for_updates: Option<bool>,
    pub notify_updates: Option<bool>,
    pub beta_channel: Option<bool>,
    pub developer_mode: Option<bool>,
}

/// Mirrors `HistoryEntry` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiHistoryEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_name: Option<String>,
    /// Present only on the live result. Historical records don't retain host timings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dictation_stats: Option<UiDictationStats>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<ow_db::history::HistoryDetails>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_device_name: Option<String>,
    /// `R-001`, `M-001` or `W-001`.
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub title: String,
    pub text: String,
    pub raw_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<ow_db::history::TranscriptVersion>,
    /// The AI alternative is only sent separately when the original is displayed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_text: Option<String>,
    pub created_at: String,
    pub duration_ms: i64,
    pub word_count: i64,
    pub source: String,
    pub model_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_context: Option<String>,
    pub tags: Vec<String>,
    pub starred: bool,
    pub cleaned_up: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiDictationStats {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<UiRecordingProfile>,
    pub transcription_ms: u64,
    pub cleanup_ms: Option<u64>,
    pub file_size_bytes: Option<u64>,
    pub remote_host: Option<String>,
    pub network_ms: Option<u64>,
    pub host_ms: Option<u64>,
    pub requests: u64,
}

/// Mirrors `HistoryQuery` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiHistoryQuery {
    pub local_only: bool,
    pub search: Option<String>,
    pub source: Option<String>,
    pub tag: Option<String>,
    pub starred_only: Option<bool>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

/// Mirrors `Partial<Pick<HistoryEntry, "title" | "tags" | "starred" | "annotations" | "version">>` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiHistoryEntryPatch {
    pub version: Option<ow_db::history::TranscriptVersion>,
    pub title: Option<String>,
    pub tags: Option<Vec<String>>,
    pub starred: Option<bool>,
    pub annotations: Option<String>,
}

/// Mirrors `stop_dictation` return shape `{ state, entry? }` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct StopDictationResponse {
    pub state: DictationState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<UiHistoryEntry>,
}

/// Mirrors `StatsSummary` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiStatsSummary {
    pub total_dictations: i64,
    pub today_words: i64,
    pub total_words: i64,
    pub average_wpm: f64,
    pub time_saved_minutes: i64,
    pub streak_days: i64,
    pub storage_used_mb: u64,
}

/// Mirrors `MeetingSpeakerSegment` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiMeetingSpeakerSegment {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker_key: Option<String>,
    #[serde(default)]
    pub channel_label: String,
    pub speaker: String,
    pub speaker_color: String,
    pub start_sec: f64,
    pub end_sec: f64,
    pub text: String,
}

/// Mirrors `MeetingInsight` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiMeetingInsight {
    pub id: String,
    pub kind: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp_sec: Option<f64>,
}

/// Desktop card metadata stays out of the remote and export summaries.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct AnnotatedCard<T> {
    #[serde(flatten)]
    pub item: T,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_badge: Option<ow_db::history::AnnotationBadge>,
}

/// Mirrors `MeetingSummary` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiMeetingSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_text: Option<String>,
    #[serde(default)]
    pub content_match: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_recording_folder: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_audio: Option<bool>,
    #[serde(default)]
    pub failed_start: bool,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_device_name: Option<String>,
    /// `R-001`, `M-001` or `W-001`.
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub title: String,
    pub started_at: String,
    pub duration_sec: i64,
    pub speaker_count: usize,
    pub word_count: i64,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalization_status: Option<String>,
    #[serde(default)]
    pub background_available: bool,
    pub has_notes: bool,
    pub has_insights: bool,
    pub engine_label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_path: Option<String>,
}

/// Mirrors `MeetingDetail` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiMeetingDetail {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<ow_meeting::capture::CaptureStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_taker_message: Option<String>,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_device_name: Option<String>,
    /// `R-001`, `M-001` or `W-001`.
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub title: String,
    pub started_at: String,
    pub duration_sec: i64,
    pub speaker_count: usize,
    pub word_count: i64,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalization_status: Option<String>,
    #[serde(default)]
    pub background_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalization: Option<ow_meeting::state::FinalizationDocument>,
    pub has_notes: bool,
    pub has_insights: bool,
    pub engine_label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_path: Option<String>,
    #[serde(default)]
    pub has_audio: bool,
    #[serde(default)]
    pub has_recording_folder: bool,
    #[serde(default)]
    pub reader_revision: String,
    #[serde(default)]
    pub speakers: Vec<ow_meeting::state::reader::ReaderSpeaker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_annotation: Option<RecordAnnotation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader_report: Option<ow_meeting::export::ReaderReport>,
    pub summary_markdown: String,
    #[serde(default)]
    pub notes_markdown: String,
    #[serde(default)]
    pub captured_notes_markdown: String,
    pub segments: Vec<UiMeetingSpeakerSegment>,
    pub insights: Vec<UiMeetingInsight>,
}

/// Mirrors `DictionaryEntry` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiDictionaryEntry {
    pub starred: bool,
    pub learned: bool,
    #[serde(default)]
    pub new: bool,
    pub protected: bool,
    pub id: String,
    pub phrase: String,
    pub replacement: String,
    pub case_sensitive: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiDictionaryEntryInput {
    pub id: Option<String>,
    pub phrase: String,
    pub replacement: String,
    #[serde(default)]
    pub case_sensitive: bool,
    pub notes: Option<String>,
}

/// Mirrors `SnippetEntry` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiSnippetEntry {
    pub allow_clipboard: bool,
    pub formatted: bool,
    pub id: String,
    pub trigger: String,
    pub expansion: String,
    pub category: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiSnippetEntryInput {
    #[serde(default)]
    pub allow_clipboard: bool,
    #[serde(default)]
    pub formatted: bool,
    pub id: Option<String>,
    pub trigger: String,
    pub expansion: String,
    #[serde(default = "default_snippet_category")]
    pub category: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_snippet_category() -> String {
    "General".to_owned()
}

/// Mirrors `AppStyleRule` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiAppStyleRule {
    pub id: String,
    pub app_name: String,
    pub category: String,
    pub tone: String,
    pub custom_instruction: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiAppStyleRuleInput {
    pub id: Option<String>,
    pub app_name: String,
    pub category: String,
    pub tone: String,
    #[serde(default)]
    pub custom_instruction: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// Mirrors `CleanupRule` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiCleanupRule {
    pub id: String,
    pub name: String,
    pub instruction: String,
    pub source: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiCleanupRuleInput {
    pub id: Option<String>,
    pub name: String,
    pub instruction: String,
    #[serde(default = "default_rule_source")]
    pub source: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_rule_source() -> String {
    "user".to_owned()
}

/// Mirrors `AudioDevice` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiAudioDevice {
    pub id: String,
    pub name: String,
    pub host_api: String,
    pub is_default: bool,
    pub is_connected: bool,
    pub sample_rate_hz: u32,
    pub channels: u16,
}

/// Mirrors `SpeechModelInfo` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiSpeechModelInfo {
    pub id: String,
    pub name: String,
    pub backend: String,
    pub family: String,
    pub size_mb: u64,
    pub storage_bytes: Option<u64>,
    pub languages: String,
    pub installed: bool,
    pub active: bool,
    pub description: String,
    pub streaming_supported: bool,
    #[serde(default)]
    pub meeting_supported: bool,
    #[serde(default)]
    pub english_only: bool,
}

/// Mirrors `RuntimeStatus` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiRuntimeStatus {
    pub recognition_hints: bool,
    pub live_preview_supported: bool,
    pub backend: String,
    pub runtime_name: String,
    pub device_active: String,
    pub loaded_model_id: Option<String>,
    pub loaded_model_name: Option<String>,
    pub ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vram_mb: Option<u64>,
    pub message: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RecordingDestination {
    pub backend: String,
    pub speech_destination: Option<String>,
    pub model: String,
    pub host: Option<String>,
    pub cleanup_provider: Option<String>,
    pub cleanup_model: Option<String>,
}

pub(super) enum SavedTake {
    New(Option<ow_remote::record_browser::PreviewAudio>),
    Retry { queued: bool },
}

/// Mirrors `UploadJob` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiUploadJob {
    pub id: String,
    pub file_name: String,
    pub file_size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_sec: Option<f64>,
    #[serde(default)]
    pub combined: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_transcript: Option<String>,
    /// The original words for one file in a successful combined transcript.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_part: Option<String>,
    #[serde(default)]
    pub cleanup_applied: bool,
    pub status: String,
    pub progress: u8,
    pub model_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiUploadFileInput {
    /// A fresh client UUID lets progress and cancellation address the row before IPC returns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub file_name: String,
    pub file_size_bytes: u64,
    #[serde(default)]
    pub file_path: Option<String>,
}

/// Result of staging a backup restore for next launch (legacy / detailed form).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RestoreStageOutcome {
    pub stage_name: String,
    pub stage_dir: String,
    pub restart_required: bool,
    pub inspection: BackupInspection,
}

/// Mirrors `stage_backup_restore` return shape `{ staged, message }` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct StageBackupRestoreResponse {
    pub staged: bool,
    pub message: String,
}

/// Mirrors `import_openwhisper_data` return shape in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ImportOpenWhisperDataResponse {
    pub imported_entries: u64,
    pub imported_meetings: u64,
    pub imported_dictionary: u64,
    pub warnings: Vec<String>,
}

/// Mirrors `ApiKeyStatus` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ApiKeyStatus {
    pub provider: String,
    pub configured: bool,
    pub source: String,
}

/// Mirrors `ApiKeyMutationResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ApiKeyMutationResult {
    pub ok: bool,
}

/// Mirrors `ApiKeyVerifyResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ApiKeyVerifyResult {
    pub valid: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models_count: Option<usize>,
}

/// Mirrors `AudioPlaybackPlayResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct AudioPlaybackPlayResult {
    pub playing: bool,
    pub duration_ms: u64,
    pub position_ms: u64,
    pub path: String,
}

/// Mirrors `AudioPlaybackPauseResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct AudioPlaybackPauseResult {
    pub playing: bool,
    pub position_ms: u64,
}

/// Mirrors `AudioPlaybackSeekResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct AudioPlaybackSeekResult {
    pub position_ms: u64,
}

/// Mirrors `AudioPlaybackStopResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct AudioPlaybackStopResult {
    pub stopped: bool,
}

/// Mirrors `AudioPlaybackState` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct AudioPlaybackState {
    pub playing: bool,
    pub path: Option<String>,
    pub position_ms: u64,
    pub duration_ms: u64,
}

/// Mirrors `RespondConsentResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RespondConsentResult {
    pub ok: bool,
}

/// Cleanup profiles as Settings and Quick Record show them. Mirrors `CleanupProfileLibrary` in
/// `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct CleanupProfileLibrary {
    pub profiles: Vec<CleanupProfile>,
    pub selected_id: String,
}
