//! Core domain types, identity, settings schema, catalogs, events, errors, and state machines
//! for OpenWhisper.
//!
//! This crate intentionally has zero OS, UI, database, or network dependencies so every
//! other crate can depend on it cheaply and run unit tests instantaneously.

pub mod catalog;
pub mod custom_speech;
pub mod dictation_language;
pub mod domain;
pub mod download_profiles;
pub mod error;
pub mod events;
pub mod hf_access;
pub mod host_jobs;
pub mod host_records;
pub mod identity;
pub mod mcp_preferences;
pub mod meeting_audio;
pub mod meeting_preferences;
pub mod meeting_screenshots;
pub mod overlay;
pub mod settings;
pub mod speech_endpoints;
mod speech_models;
pub mod state;
pub mod term_corrections;
pub mod tray;
pub mod window_layout;
pub mod words;

// Preserve top-level re-exports used across workspace crates.
pub use catalog::{
    CloudSpeechEndpoint, ComponentArchive, ComponentInfo, ComponentPlatformEntry, ComponentState,
    EngineMissing, HostCapabilities, LanguageInfo, ModelArtifact, ModelCacheFileSpec,
    ModelCacheSpec, NvidiaGpu, NvidiaGpuInfo, PlatformTag, ResolvedEngine, ResolvedMeetingSpeech,
    ResolvedRuntime, SpeechBackendKind, SpeechModelDescriptor, StagedChange,
    WhisperModelDescriptor, format_gb, gpu_runtime_offer, is_cached, is_cached_in_dir,
    missing_runtime, short_gpu_name,
};
pub use domain::{
    AppCategory, AppStyleRule, AppSurface, AudioDeviceInfo, CleanupRule, DictationStatsSummary,
    DictionaryEntry, EntryKind, FeatureStatsSummary, HotkeyAction, HotkeyBinding, JobId, JobLane,
    MeetingInsight, MeetingInsightStatus, MeetingRecord, MeetingSegment, PeriodStatsSummary,
    RecordAnnotation, RemoteHostInfo, SnippetEntry, SpeakerSource, TranscriptionRecord,
    WalkthroughSession, WalkthroughShot, WritingTone,
};
pub use error::{CoreError, CoreResult};
pub use events::{
    AppEvent, EventAppInfo, EventCleanupInfo, EventEnvelope, EventMeetingSegment, EventsGapReason,
    JobSource, TranscriptionFailureKind,
};
pub use hf_access::{
    AccessDecision, ConsentAction, DownloadErrorLink, HuggingFaceAccessCoordinator,
    describe_model_download_error, format_download_mb, format_download_size, is_hf_hub_offline,
};
pub use identity::{
    AppIdentity, AppInfo, AppPaths, BackupKind, EnvLookup, MapEnv, ProcessEnv, TargetOs,
};
pub use settings::{
    AiCleanupSettings, AppSettings, AppearanceSettings, AudioSettings, AutomationSettings,
    BatchRelation, CleanupLevel, GeneralSettings, HfAccessPolicy, HotkeySettings,
    InsightReviewSensitivity, MeetingAsrSource, MeetingServerBind, MeetingSettings,
    MeetingSpeakerIdBackend, PasteFocusSettings, PersonalizeSettings, PrivacyConsentSettings,
    ReasoningEffort, RecordingOverlayLook, RecordingRetentionMode, RecordingTriggerMode,
    RemoteRecordsLocation, RemoteSettings, SpeechSettings, StreamingOverlayLayout,
    TypeSafeProvider, TypeSafeTextModel, UiTheme, UpdatesBackupSettings, WalkthroughCopyFormat,
    WalkthroughPageSize, WalkthroughSettings, WalkthroughSnapMode,
};
pub use speech_endpoints::{
    DEFAULT_API_MODEL, HOSTED_TIMEOUT_S, OPENAI_RETIREMENT_DATE, OPENAI_RETIRING_MODELS,
    SELF_HOSTED_TIMEOUT_S, SPEECH_ENDPOINT_IDS, SpeechEndpoint, audio_destination_sentence,
    configured_endpoint, credential_owners, destination, endpoint_model, is_loopback_url,
    is_openai_model_retired, is_speech_model, list_models, normalize_base_url, save_model,
    save_selection, save_server, selected_endpoint, selected_model, valid_server_url,
    validate_api_key_env,
};
pub use state::{
    ActivitySnapshot, ActivityState, DictationState, DictationStateMachine, MeetingState,
    MeetingStateMachine, OverlayState, ShutdownPlan, ShutdownReport, ShutdownStep, ShutdownTask,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_info_populates_version_and_platform() {
        let info = AppInfo::current();
        assert_eq!(info.name, "RustyWhisper");
        assert!(!info.version.is_empty());
        assert!(!info.platform.is_empty());
    }

    #[test]
    fn dictation_state_serializes_as_snake_case() {
        let json = serde_json::to_string(&DictationState::CleaningUp).expect("serialize state");
        assert_eq!(json, "\"cleaning_up\"");
    }

    #[test]
    fn realistic_python_openwhisper_settings_json_round_trips_losslessly() {
        let python_settings = r#"{
            "selected_model": "parakeet",
            "api_transcription_model": "gpt-transcribe",
            "api_transcription_endpoint": "openai",
            "auto_paste": true,
            "copy_clipboard": true,
            "restore_clipboard": true,
            "minimize_tray": true,
            "ui_theme": "dark",
            "ui_font_scale": 115,
            "recording_overlay_look": "bars",
            "recording_trigger_mode": "push_hold",
            "recording_hands_free_latch": true,
            "local_asr_models": {
                "parakeet": "orukeet-v0.1"
            },
            "local_asr_devices": {
                "parakeet": "auto"
            },
            "local_asr_language": "en",
            "dictation_languages": ["en", "es"],
            "dictation_active_language": "es",
            "transcript_cleanup_enabled": true,
            "transcript_cleanup_level": "high",
            "transcript_cleanup_provider": "openrouter",
            "transcript_cleanup_model": "openrouter/free",
            "transcript_cleanup_reasoning": "low",
            "meeting_language": "auto",
            "meeting_speaker_id_backend": "openai",
            "mcp_enabled": true,
            "mcp_port": 8767,
            "remote_host_port": 47821,
            "hotkeys": {
                "record_toggle": "kp *",
                "cancel": "kp -"
            },
            "whisper_model": "turbo",
            "whisper_device": "cuda",
            "whisper_compute_type": "int8",
            "upstream_future_key": ["keep", "me", 123]
        }"#;

        let settings = AppSettings::from_json_str(python_settings).expect("parse python settings");
        settings.validate().expect("validate python settings");

        assert_eq!(settings.appearance.ui_font_scale, 115);
        assert_eq!(
            settings.audio.recording_trigger_mode,
            RecordingTriggerMode::PushHold
        );
        assert_eq!(
            catalog::selected_model_for_backend(&settings, "parakeet").unwrap(),
            "orukeet-v0.1"
        );
        assert_eq!(
            settings.effective_meeting_speaker_id_backend(),
            MeetingSpeakerIdBackend::Local
        );
        assert_eq!(
            settings.extra.get("whisper_model"),
            Some(&serde_json::json!("turbo"))
        );
        assert_eq!(
            settings.extra.get("upstream_future_key"),
            Some(&serde_json::json!(["keep", "me", 123]))
        );

        let serialized = settings.to_json_string_pretty().expect("serialize");
        let reparsed = AppSettings::from_json_str(&serialized).expect("reparse");
        assert_eq!(settings, reparsed);
    }

    #[test]
    fn domain_records_and_stats_helpers_work() {
        let rec = TranscriptionRecord {
            id: "rec-1".to_owned(),
            text: "Hello world from RustyWhisper".to_owned(),
            raw_text: Some("uh hello world from RustyWhisper".to_owned()),
            cleaned_text: Some("Hello world from RustyWhisper".to_owned()),
            timestamp: "2026-12-14T08:00:00Z".to_owned(),
            model: "parakeet-v3".to_owned(),
            audio_file: Some("recording_001.wav".to_owned()),
            transcription_time: Some(0.12),
            audio_duration: Some(2.5),
            file_size: Some(80_000),
            cleanup_provider: None,
            cleanup_model: None,
            cleanup_level: None,
            source_name: Some("Quick Record".to_owned()),
            title: None,
            entry_kind: Some(EntryKind::Dictation),
            language: Some("en".to_owned()),
            app_id: None,
            app_name: None,
            app_category: None,
            ref_prefix: Some("R".to_owned()),
            record_number: Some(7),
            origin_device_id: None,
            origin_device_name: None,
        };
        assert_eq!(rec.formatted_ref(), "R-007");
        assert_eq!(rec.preview_text(), "Hello world from RustyWhisper");

        let stats = DictationStatsSummary {
            words_all_time: 12_345,
            entries: 100,
            day_streak: 4,
            longest_streak: 10,
            dictated_today: true,
            first_day: Some("2026-10-01".to_owned()),
            activity: vec![],
            periods: vec![PeriodStatsSummary {
                key: "week".to_owned(),
                days: Some(7),
                words: 1200,
                average_wpm: 120.0,
                ..PeriodStatsSummary::default()
            }],
        };
        assert_eq!(stats.next_milestone(), 25_000);
        // 1200/40 - 1200/120 = 30 - 10 = 20 minutes saved
        assert!((stats.periods[0].minutes_saved() - 20.0).abs() < 1e-6);

        let dict = DictionaryEntry {
            id: "d1".to_owned(),
            term: "OpenWhisper".to_owned(),
            starred: true,
            heard: vec!["open whisper".to_owned()],
            learned: false,
            new: false,
            protected: false,
        };
        dict.validate().expect("valid dictionary entry");

        let snippet = SnippetEntry {
            id: "s1".to_owned(),
            trigger: "my email".to_owned(),
            text: "alice@example.com".to_owned(),
            formatted: false,
        };
        snippet.validate().expect("valid snippet entry");

        let bad_dict = DictionaryEntry {
            id: "d2".to_owned(),
            term: "   ".to_owned(),
            starred: false,
            heard: vec![],
            learned: false,
            new: false,
            protected: false,
        };
        assert!(bad_dict.validate().is_err());

        let bad_snippet = SnippetEntry {
            id: "s2".to_owned(),
            trigger: "x".to_owned(),
            text: "expanded".to_owned(),
            formatted: false,
        };
        assert!(bad_snippet.validate().is_err());

        let meeting = MeetingRecord {
            id: "m1".to_owned(),
            meeting_number: Some(12),
            title: "Standup".to_owned(),
            status: MeetingState::Ended,
            started_at: "2026-12-14T08:00:00Z".to_owned(),
            ended_at: Some("2026-12-14T08:15:00Z".to_owned()),
            paused_total_s: 0.0,
            cloud_enabled: false,
            asr_model: Some("parakeet-v3".to_owned()),
            agent_provider: None,
            agent_model: None,
            spool_dir: "meetings/m1".to_owned(),
            state_seq: 4,
            origin_device_id: None,
            origin_device_name: None,
        };
        assert_eq!(meeting.formatted_ref(), "M-012");

        let wt = WalkthroughSession {
            id: "w1".to_owned(),
            walkthrough_number: Some(3),
            title: "Setup".to_owned(),
            folder_name: "walkthrough-003".to_owned(),
            started_at: "2026-12-14T09:00:00Z".to_owned(),
            ended_at: None,
            duration_s: 14.2,
            auto_mode: false,
            shots: vec![],
            transcript: String::new(),
            writeup_markdown: None,
            written_up: false,
        };
        assert_eq!(wt.formatted_ref(), "W-003");
        assert!(JobSource::Hotkey.is_user_started());
        assert!(!JobSource::Api.is_user_started());
    }
}
