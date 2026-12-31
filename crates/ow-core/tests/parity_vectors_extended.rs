//! Extended parity golden-vector tests for `ow-core`.
//!
//! Covers remaining high-value upstream case modules from `tools/parity/cases/`:
//! - `services.settings.py` & `services.settings_meeting.py` (migrations, bounds, validation, dropped keys)
//! - `services.setting_types.py` (typed setting aliases, clamping, text trimming & 2000-codepoint cap, junk rejection)
//! - `services.guided_setup.py` (guided setup state persistence & prior-data path contracts)
//! - `services.meeting_rerun.py` (meeting speech resolution, language normalization, speaker pass gating & restore sanitization)
//! - `services.meeting_agent_route.py` (installed agent vs built-in loop route settings & stored meeting route fields)
//! - `services.diagnostics.py` (diagnostics paths, `AppInfo`, failure event classification & structured `CoreError` contracts)
//! - `services.local_asr.languages.py` & `services.dictation_language.py` (language catalog & locale codes)
//! - `services.component_catalog.py` & `services.model_catalog.py` (`a14-in-process-runtime-copy`, compatibility)
//! - `services.application_controller.py` (state machines, `ActivityState` refusal precedence, `ShutdownPlan`)

use std::str::FromStr;

use ow_core::catalog::{
    self, AUTO_LANGUAGE_CODE, CLOUD_SPEECH_ENDPOINTS, COMPONENT_API_VERSION, COMPONENT_CATALOG,
    ComponentArchive, ComponentPlatformEntry, ComponentState, EngineMissing, HostCapabilities,
    LANGUAGES, PlatformTag, SPEECH_MODELS, SpeechBackendKind, StagedChange, WHISPER_MODELS,
    component_id,
};
use ow_core::domain::{JobId, MeetingRecord};
use ow_core::error::CoreError;
use ow_core::events::{AppEvent, EventsGapReason, TranscriptionFailureKind};
use ow_core::identity::{AppIdentity, AppInfo, AppPaths, MapEnv, TargetOs};
use ow_core::settings::{
    AppSettings, LEGACY_STREAMING_KEYS, MeetingAsrSource, MeetingSpeakerIdBackend,
    RecordingOverlayLook, UiTheme, VALID_UI_FONT_SCALES, VALID_WALKTHROUGH_CAPTURE_DELAYS,
};
use ow_core::state::{
    ActivitySnapshot, ActivityState, DictationState, DictationStateMachine, MeetingState,
    MeetingStateMachine, OverlayState, ShutdownPlan, ShutdownStep,
};
use serde_json::json;

#[test]
fn settings_migrations_validation_and_dropped_keys_round_trip() {
    // Empty selected_model migrates to "parakeet"; legacy overlay aliases migrate cleanly.
    let raw = json!({
        "selected_model": "",
        "recording_overlay_look": "live",
        "meeting_agent_core": "direct",
        "streaming_overlay_font_size": 4,
        "ui_font_scale": 125,
        "max_saved_recordings": 0,
        "max_saved_recordings_mb": 0,
        "walkthrough_capture_delay": 7,
        "meeting_language": "   ",
        "transcript_batch_custom_instructions": format!("  {}  ", "é".repeat(2500)),
        "walkthrough_title": "   ",
        "walkthrough_write_up_instructions": "  Be concise.  ",
        // Legacy FioriVoce field aliases
        "fv_speech_runtime": "cpu",
        "fv_runtime_dir": r"D:\runtimes\nemo",
        "fv_meeting_remote_fingerprint": "SHA256:peer-1",
        "fv_cleanup_agent_consent": "codex",
        "fv_import": { "source": "OpenWhisper", "imported_at": "2026-12-01T00:00:00Z" },
        // Dropped-engine keys that must round-trip losslessly in `extra`
        "whisper_model": "large-v3",
        "whisper_device": "cuda",
        "whisper_compute_type": "float16",
        "custom_whisper_models": ["distil-large-v3"],
        "nemotron_chunk_ms": 160,
        "moonshine_variant": "base"
    })
    .to_string();

    let mut settings = AppSettings::from_json_str(&raw).expect("parse and migrate");
    settings.validate().expect("migrated settings validate");

    assert_eq!(settings.speech.selected_model, "parakeet");
    assert_eq!(
        settings.appearance.recording_overlay_look,
        RecordingOverlayLook::Ribbon
    );
    assert_eq!(settings.meetings.meeting_agent_core, "pi");
    assert_eq!(settings.appearance.streaming_overlay_font_size, 10);
    assert_eq!(settings.appearance.ui_font_scale, 100);
    assert_eq!(settings.audio.max_saved_recordings, 1);
    assert_eq!(settings.audio.max_saved_recordings_mb, 1);
    assert_eq!(settings.walkthroughs.walkthrough_capture_delay, 0);
    assert_eq!(settings.meetings.meeting_language, "auto");
    assert_eq!(
        settings
            .ai
            .transcript_batch_custom_instructions
            .chars()
            .count(),
        2000
    );
    assert_eq!(settings.walkthroughs.walkthrough_title, "Walkthrough");
    assert_eq!(
        settings.walkthroughs.walkthrough_write_up_instructions,
        "Be concise."
    );
    assert_eq!(settings.speech.speech_runtime, "cpu");
    assert_eq!(settings.speech.runtime_dir, r"D:\runtimes\nemo");
    assert_eq!(
        settings.meetings.meeting_remote_fingerprint,
        "SHA256:peer-1"
    );
    assert_eq!(settings.ai.cleanup_agent_consent, "codex");
    assert!(settings.updates.import_metadata.is_some());

    // Bubbles alias -> Baitball
    let bubbles = AppSettings::from_json_str(r#"{"recording_overlay_look":"bubbles"}"#)
        .expect("parse bubbles alias");
    assert_eq!(
        bubbles.appearance.recording_overlay_look,
        RecordingOverlayLook::Baitball
    );

    // Dropped-engine keys survive full JSON round-trip intact
    for key in [
        "whisper_model",
        "whisper_device",
        "whisper_compute_type",
        "custom_whisper_models",
        "nemotron_chunk_ms",
        "moonshine_variant",
    ] {
        assert!(
            settings.extra.contains_key(key),
            "expected dropped key {key} in extra"
        );
    }
    let reserialized = settings.to_json_string_pretty().expect("serialize");
    let reparsed = AppSettings::from_json_str(&reserialized).expect("reparse");
    assert_eq!(reparsed, settings);

    // Dropping legacy streaming keys touches only LEGACY_STREAMING_KEYS
    for &legacy in LEGACY_STREAMING_KEYS {
        settings.extra.insert(legacy.to_owned(), json!(true));
    }
    assert_eq!(
        settings.drop_legacy_streaming_keys(),
        LEGACY_STREAMING_KEYS.len()
    );
    assert_eq!(settings.drop_legacy_streaming_keys(), 0);
    assert!(settings.extra.contains_key("whisper_model"));

    // All valid font scales and walkthrough delays pass validate()
    for &scale in VALID_UI_FONT_SCALES {
        let mut s = AppSettings::default();
        s.appearance.ui_font_scale = scale;
        assert!(s.validate().is_ok(), "scale {scale} should validate");
    }
    for &delay in VALID_WALKTHROUGH_CAPTURE_DELAYS {
        let mut s = AppSettings::default();
        s.walkthroughs.walkthrough_capture_delay = delay;
        assert!(s.validate().is_ok(), "delay {delay} should validate");
    }

    // Explicit validation error vectors
    let mut bad_mcp = AppSettings::default();
    bad_mcp.automation.mcp_port = 0;
    assert!(matches!(
        bad_mcp.validate(),
        Err(CoreError::Validation { ref field, .. }) if field == "mcp_port"
    ));

    let mut bad_remote = AppSettings::default();
    bad_remote.remote.remote_host_port = 0;
    assert!(matches!(
        bad_remote.validate(),
        Err(CoreError::Validation { ref field, .. }) if field == "remote_host_port"
    ));

    let mut bad_chunk = AppSettings::default();
    bad_chunk.audio.streaming_chunk_duration = f64::NAN;
    assert!(matches!(
        bad_chunk.validate(),
        Err(CoreError::Validation { ref field, .. }) if field == "streaming_chunk_duration"
    ));
    bad_chunk.audio.streaming_chunk_duration = -0.5;
    assert!(matches!(
        bad_chunk.validate(),
        Err(CoreError::Validation { ref field, .. }) if field == "streaming_chunk_duration"
    ));

    let mut bad_rt = AppSettings::default();
    bad_rt.speech.speech_runtime = "vulkan".to_owned();
    assert!(matches!(
        bad_rt.validate(),
        Err(CoreError::Validation { ref field, .. }) if field == "speech_runtime"
    ));

    let mut bad_model = AppSettings::default();
    bad_model.speech.selected_model = "   ".to_owned();
    assert!(matches!(
        bad_model.validate(),
        Err(CoreError::Validation { ref field, .. }) if field == "selected_model"
    ));

    // Resolved hotkeys fall back to platform defaults when unset and preserve custom map when set
    assert_eq!(
        AppSettings::default()
            .resolved_hotkeys(TargetOs::Linux)
            .get("record_toggle")
            .map(String::as_str),
        Some("kp *")
    );
    let custom_hk = AppSettings::from_json_str(r#"{"hotkeys":{"record_toggle":"f8"}}"#)
        .expect("parse custom hotkeys");
    assert_eq!(
        custom_hk
            .resolved_hotkeys(TargetOs::Windows)
            .get("record_toggle")
            .map(String::as_str),
        Some("f8")
    );

    // Speaker backend effective reading (a10-openai-speakers-read-local)
    let mut spk = AppSettings::default();
    spk.meetings.meeting_speaker_id_backend = MeetingSpeakerIdBackend::OpenAi;
    assert_eq!(
        spk.effective_meeting_speaker_id_backend(),
        MeetingSpeakerIdBackend::Local
    );
    spk.meetings.meeting_speaker_id_backend = MeetingSpeakerIdBackend::Off;
    assert_eq!(
        spk.effective_meeting_speaker_id_backend(),
        MeetingSpeakerIdBackend::Off
    );
}

#[test]
fn language_catalog_and_backend_locale_code_vectors() {
    // Full 29-entry catalog matches MeetingLanguage.CHOICES (auto + 28 ISO codes)
    assert_eq!(LANGUAGES.len(), 29);
    assert_eq!(LANGUAGES[0].code, AUTO_LANGUAGE_CODE);
    assert_eq!(LANGUAGES[0].short_label, "AUTO");

    // Case-insensitive and whitespace-trimmed lookup
    assert_eq!(
        catalog::find_language("en").map(|l| l.name),
        Some("English")
    );
    assert_eq!(
        catalog::find_language(" EN ").map(|l| l.name),
        Some("English")
    );
    assert_eq!(
        catalog::find_language("uk").map(|l| l.name),
        Some("Ukrainian")
    );
    assert_eq!(catalog::find_language("he").map(|l| l.name), Some("Hebrew"));
    assert_eq!(
        catalog::find_language("AUTO").map(|l| l.short_label),
        Some("AUTO")
    );
    assert!(catalog::find_language("xx").is_none());
    assert!(catalog::find_language("").is_none());

    // Golden label & short_label cases from services.dictation_language.py
    assert_eq!(catalog::language_label("en"), "English");
    assert_eq!(catalog::language_label("es"), "Spanish");
    assert_eq!(catalog::language_label("zh"), "Chinese");
    assert_eq!(catalog::language_label("auto"), "Detect automatically");
    assert_eq!(catalog::language_label("xx"), "xx");
    assert_eq!(catalog::language_label(""), "");

    assert_eq!(catalog::language_short_label("en"), "EN");
    assert_eq!(catalog::language_short_label("auto"), "AUTO");
    assert_eq!(catalog::language_short_label("AUTO"), "AUTO");
    assert_eq!(catalog::language_short_label("pt-BR"), "PT-BR");
    assert_eq!(catalog::language_short_label("  fr "), "FR");
    assert_eq!(catalog::language_short_label(""), "");

    // accepted_languages excludes "auto" and respects model/backend boundaries
    let parakeet_langs = catalog::accepted_languages("parakeet", None);
    assert_eq!(parakeet_langs, vec!["en", "ru", "es", "fr", "pt"]);
    assert!(!parakeet_langs.contains(&"auto"));

    assert_eq!(
        catalog::accepted_languages("parakeet", Some("orukeet-v0.1")),
        vec!["en", "ru", "es", "fr", "pt"]
    );
    assert_eq!(
        catalog::accepted_languages("parakeet_unified", None),
        vec!["en"]
    );
    assert_eq!(
        catalog::accepted_languages("parakeet_unified", Some("parakeet-unified-en")),
        vec!["en"]
    );
    assert_eq!(
        catalog::accepted_languages("local_whisper", Some("tiny.en")),
        vec!["en"]
    );
    assert_eq!(
        catalog::accepted_languages("local_whisper", Some("turbo")).len(),
        28
    );
    assert_eq!(catalog::accepted_languages("api", None).len(), 28);
    assert_eq!(catalog::accepted_languages("remote", None).len(), 28);
    assert_eq!(catalog::accepted_languages("nonsense", None), vec!["en"]);
}

#[test]
fn model_and_component_catalog_in_process_copy_and_compatibility() {
    // PlatformTag OS/arch normalization
    assert_eq!(
        PlatformTag::from_os_arch("windows", "x86_64"),
        Some(PlatformTag::WinAmd64)
    );
    assert_eq!(
        PlatformTag::from_os_arch("win32", "AMD64"),
        Some(PlatformTag::WinAmd64)
    );
    assert_eq!(
        PlatformTag::from_os_arch("linux", "x64"),
        Some(PlatformTag::LinuxX86_64)
    );
    assert_eq!(
        PlatformTag::from_os_arch("linux", "arm64"),
        Some(PlatformTag::LinuxAarch64)
    );
    assert_eq!(
        PlatformTag::from_os_arch("macos", "aarch64"),
        Some(PlatformTag::DarwinArm64)
    );
    assert_eq!(
        PlatformTag::from_os_arch("darwin", "x86_64"),
        Some(PlatformTag::DarwinX86_64)
    );
    assert_eq!(PlatformTag::from_os_arch("freebsd", "x86_64"), None);

    // Every published model artifact has a pinned 64-char hex SHA-256 and HTTPS URL
    assert!(SPEECH_MODELS.len() >= 3);
    for model in SPEECH_MODELS {
        assert!(!model.key.is_empty());
        assert!(!model.label.is_empty());
        for art in model.artifacts {
            assert!(
                art.url.starts_with("https://"),
                "model {} artifact {} must use HTTPS",
                model.key,
                art.name
            );
            assert_eq!(art.sha256.len(), 64);
            assert!(art.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
            assert!(art.size_bytes > 0);
        }
    }

    // Backend-family isolation in selected_model_for_backend
    let mut settings = AppSettings::default();
    settings
        .speech
        .local_asr_models
        .insert("parakeet".to_owned(), "parakeet-unified-en".to_owned());
    assert_eq!(
        catalog::selected_model_for_backend(&settings, "parakeet").unwrap(),
        "parakeet-v3"
    );
    settings
        .speech
        .local_asr_models
        .insert("parakeet".to_owned(), "orukeet-v0.1".to_owned());
    assert_eq!(
        catalog::selected_model_for_backend(&settings, "parakeet").unwrap(),
        "orukeet-v0.1"
    );
    assert!(catalog::default_model_for_backend("unknown").is_err());
    assert_eq!(catalog::backend_of_model("orukeet-v0.1"), "parakeet");
    assert_eq!(catalog::backend_of_model("turbo"), "local_whisper");
    assert!(
        WHISPER_MODELS
            .iter()
            .any(|w| w.key == "turbo" && !w.english_only)
    );
    assert!(
        WHISPER_MODELS
            .iter()
            .any(|w| w.key == "tiny.en" && w.english_only)
    );

    // Device clamping per backend
    settings
        .speech
        .local_asr_devices
        .insert("parakeet_mlx".to_owned(), "cuda".to_owned());
    assert_eq!(
        catalog::selected_device_for_backend(&settings, "parakeet_mlx"),
        "auto"
    );
    assert_eq!(
        catalog::selected_device_for_backend(&settings, "moonshine"),
        "cpu"
    );

    // Cloud speech endpoints: OpenAI hosted, Speaches/whisper.cpp local
    assert!(CLOUD_SPEECH_ENDPOINTS.len() >= 10);
    let openai = catalog::find_cloud_endpoint("openai").expect("openai endpoint");
    assert!(openai.hosted);
    assert_eq!(openai.default_model, "gpt-transcribe");
    assert_eq!(openai.api_key_env, "OPENAI_API_KEY");
    let custom = catalog::find_cloud_endpoint("custom").expect("custom endpoint");
    assert!(!custom.hosted);
    assert!(custom.base_url.is_none());

    // a14-in-process-runtime-copy: NeMo component copy describes native libraries, never Python/worker process
    for entry in COMPONENT_CATALOG {
        let lower_summary = entry.summary.to_ascii_lowercase();
        assert!(
            !lower_summary.contains("python") && !lower_summary.contains("worker process"),
            "component {} summary leaked Python/worker copy: {}",
            entry.component_id,
            entry.summary
        );
        if entry.published {
            assert!(entry.is_published());
            assert!(entry.download_bytes() > 0);
        }
    }
    for platform in [
        PlatformTag::WinAmd64,
        PlatformTag::LinuxX86_64,
        PlatformTag::LinuxAarch64,
        PlatformTag::DarwinArm64,
    ] {
        let cpu = catalog::find_component_entry(component_id::ONNXRUNTIME_CPU, platform).unwrap();
        assert!(cpu.is_published());
        assert_eq!(cpu.version, "1.29.0");
        assert!(
            cpu.archives[0]
                .url
                .starts_with("https://github.com/microsoft/onnxruntime/releases/")
        );
    }

    // Compatibility checks: API mismatch, platform mismatch, macOS minimum version
    let mac_host_old = HostCapabilities {
        platform: Some(PlatformTag::DarwinArm64),
        macos_version: Some(vec![13, 6]),
        ..HostCapabilities::default()
    };
    const FAKE_ARCHIVE: &[ComponentArchive] = &[ComponentArchive {
        name: "runtime.tar.gz",
        url: "https://example.com/runtime.tar.gz",
        sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        size_bytes: 1024,
        extract: "tar",
    }];
    let api_mismatch = ComponentPlatformEntry {
        component_id: component_id::ASR_NVIDIA_CPU,
        display_name: "Test",
        summary: "Test",
        platform: PlatformTag::DarwinArm64,
        version: "0.1.0",
        component_api: COMPONENT_API_VERSION + 1,
        published: true,
        install_bytes: 1024,
        macos_min: None,
        archives: FAKE_ARCHIVE,
    };
    assert!(
        catalog::check_component_compatibility(&api_mismatch, &mac_host_old)
            .unwrap_err()
            .contains("component API")
    );

    let macos_min_entry = ComponentPlatformEntry {
        component_api: COMPONENT_API_VERSION,
        macos_min: Some("14.0"),
        ..api_mismatch
    };
    assert!(
        catalog::check_component_compatibility(&macos_min_entry, &mac_host_old)
            .unwrap_err()
            .contains("macOS 14.0")
    );
    let mac_host_new = HostCapabilities {
        macos_version: Some(vec![14, 2]),
        ..mac_host_old.clone()
    };
    assert!(catalog::check_component_compatibility(&macos_min_entry, &mac_host_new).is_ok());

    // Platform available components & Apple Silicon Metal fallback
    let win_ids = catalog::available_component_ids(&HostCapabilities {
        platform: Some(PlatformTag::WinAmd64),
        ..HostCapabilities::default()
    });
    assert!(win_ids.contains(&component_id::ASR_NVIDIA_CPU));
    assert!(win_ids.contains(&component_id::ASR_NVIDIA_CUDA));
    assert!(win_ids.contains(&component_id::ASR_TRANSCRIBE));
    assert!(!win_ids.contains(&component_id::ASR_NVIDIA_METAL));

    let mac_cpu_only = HostCapabilities {
        platform: Some(PlatformTag::DarwinArm64),
        installed_components: [component_id::ASR_NVIDIA_CPU.to_owned()]
            .into_iter()
            .collect(),
        ..HostCapabilities::default()
    };
    let mac_auto = catalog::resolve_runtime("parakeet", "auto", &mac_cpu_only).unwrap();
    assert_eq!(mac_auto.component_id, component_id::ASR_NVIDIA_CPU);
    assert_eq!(mac_auto.device, "cpu");
    assert!(mac_auto.fell_back_to_cpu);

    // parakeet_mlx rejects CUDA explicitly
    assert!(matches!(
        catalog::resolve_runtime("parakeet_mlx", "cuda", &mac_cpu_only),
        Err(CoreError::UnsupportedDevice { .. })
    ));

    // resolve_local_engine reports ModelMissing when runtime is present but weights are absent
    let win_ready_host = HostCapabilities {
        platform: Some(PlatformTag::WinAmd64),
        installed_components: [component_id::ASR_NVIDIA_CPU.to_owned()]
            .into_iter()
            .collect(),
        ..HostCapabilities::default()
    };
    let model_missing =
        catalog::resolve_local_engine(&AppSettings::default(), &win_ready_host, false)
            .expect("resolve");
    assert_eq!(model_missing.missing_state, EngineMissing::ModelMissing);
    assert!(!model_missing.is_usable());
    assert!(
        model_missing
            .missing_message
            .as_deref()
            .unwrap_or("")
            .contains("Download")
    );

    let fully_ready = catalog::resolve_local_engine(&AppSettings::default(), &win_ready_host, true)
        .expect("resolve");
    assert!(fully_ready.is_usable());

    // Meeting speech without confirmed fingerprint stays local even when separate=true & source=Remote
    let mut unconfirmed_remote = AppSettings::default();
    unconfirmed_remote.meetings.meeting_speech_separate = true;
    unconfirmed_remote.meetings.meeting_asr_source = MeetingAsrSource::Remote;
    unconfirmed_remote.meetings.meeting_remote_fingerprint = "   ".to_owned();
    assert_eq!(
        catalog::resolve_meeting_speech(&unconfirmed_remote).source,
        MeetingAsrSource::Local
    );

    // ComponentState & StagedChange enums
    assert!(ComponentState::Installed.is_usable());
    assert!(ComponentState::External.is_usable());
    assert!(ComponentState::UpdateAvailable.is_usable());
    assert!(!ComponentState::NotInstalled.is_usable());
    assert!(!ComponentState::Incompatible.is_usable());
    assert!(!ComponentState::Broken.is_usable());
    assert_eq!(StagedChange::default(), StagedChange::None);
    assert!(SpeechBackendKind::Parakeet.is_local());
    assert!(!SpeechBackendKind::Remote.is_local());
    assert!(!SpeechBackendKind::Api.is_local());
}

#[test]
fn state_machines_activity_busy_gates_and_shutdown_plan_parity() {
    // DictationStateMachine exhaustive legal path + illegal jump rejections
    let mut dsm = DictationStateMachine::new();
    assert!(!dsm.state().is_active());
    assert!(dsm.transition(DictationState::CleaningUp).is_err());
    assert!(dsm.transition(DictationState::Pasting).is_err());

    // Direct upload/file path: Idle -> Transcribing -> Pasting -> Idle
    assert_eq!(
        dsm.transition(DictationState::Transcribing).unwrap(),
        DictationState::Transcribing
    );
    assert!(dsm.state().is_active());
    assert!(dsm.transition(DictationState::Recording).is_err());
    assert_eq!(
        dsm.transition(DictationState::Pasting).unwrap(),
        DictationState::Pasting
    );
    assert_eq!(
        dsm.transition(DictationState::Idle).unwrap(),
        DictationState::Idle
    );

    // Cancel from CleaningUp resets cleanly to Idle
    dsm.transition(DictationState::Recording).unwrap();
    dsm.transition(DictationState::Transcribing).unwrap();
    dsm.transition(DictationState::CleaningUp).unwrap();
    assert_eq!(dsm.cancel(), DictationState::Idle);

    // MeetingStateMachine including NeedsRecovery path and illegal transitions
    let mut msm = MeetingStateMachine::default();
    assert_eq!(msm.state(), MeetingState::Idle);
    assert!(msm.transition(MeetingState::Active).is_err());
    msm.transition(MeetingState::NeedsRecovery).unwrap();
    assert!(!msm.state().is_live());
    assert!(!msm.state().is_busy());
    msm.transition(MeetingState::Finalizing).unwrap();
    assert!(msm.state().is_busy());
    msm.transition(MeetingState::Ended).unwrap();
    msm.transition(MeetingState::Starting).unwrap();
    assert!(msm.state().is_live());
    msm.transition(MeetingState::Failed).unwrap();
    assert!(!msm.state().is_live());
    assert!(!msm.state().is_busy());
    msm.transition(MeetingState::Idle).unwrap();

    // OverlayState listening vs moment classification and strict snake_case parsing
    for listening in [
        OverlayState::Recording,
        OverlayState::CommandListening,
        OverlayState::WalkthroughRecording,
    ] {
        assert!(listening.is_listening());
        assert!(!listening.is_moment());
        assert_eq!(
            OverlayState::from_str(listening.as_str()).unwrap(),
            listening
        );
    }
    for moment in [
        OverlayState::Canceling,
        OverlayState::SttEnabled,
        OverlayState::SttDisabled,
        OverlayState::WalkthroughCanceled,
    ] {
        assert!(moment.is_moment());
        assert!(!moment.is_listening());
        assert_eq!(OverlayState::from_str(moment.as_str()).unwrap(), moment);
    }
    assert!(OverlayState::from_str("unknown_state").is_err());

    // ActivityState change detection and refusal gate precedence
    let mut activity = ActivityState::new(ActivitySnapshot::default());
    // No-op update returns None
    assert!(activity.update(|_| {}).is_none());
    // Before startup_ready, backup & walkthrough library are refused
    assert!(
        activity
            .snapshot()
            .refuse_backup("RustyWhisper")
            .unwrap()
            .contains("finish starting")
    );
    assert!(
        activity
            .snapshot()
            .refuse_walkthrough_library("RustyWhisper")
            .unwrap()
            .contains("finish starting")
    );

    assert!(activity.update(|s| s.startup_ready = true).is_some());
    assert!(activity.snapshot().refuse_backup("RustyWhisper").is_none());
    assert!(
        activity
            .snapshot()
            .refuse_walkthrough_library("RustyWhisper")
            .is_none()
    );

    // Dictation refusal precedence: backup > meeting_setup_open > meeting_active
    activity.update(|s| {
        s.backup_in_progress = true;
        s.meeting_setup_open = true;
        s.meeting_active = true;
    });
    assert!(
        activity
            .snapshot()
            .refuse_dictation()
            .unwrap()
            .contains("backup")
    );
    activity.update(|s| s.backup_in_progress = false);
    assert!(
        activity
            .snapshot()
            .refuse_dictation()
            .unwrap()
            .contains("Meeting Mode setup")
    );
    activity.update(|s| s.meeting_setup_open = false);
    // Dictating during a meeting is allowed; the meeting leaves those words out.
    assert!(activity.check_dictation_allowed().is_ok());
    assert!(activity.check_engine_load_allowed().is_err());

    // Plain recording/transcribing NEVER blocks walkthrough library, but walkthrough_job/write_up does
    activity.update(|s| {
        s.meeting_active = false;
        s.recording = true;
        s.transcribing = true;
    });
    assert!(
        activity
            .snapshot()
            .refuse_walkthrough_library("RustyWhisper")
            .is_none()
    );
    assert!(activity.snapshot().refuse_backup("RustyWhisper").is_some());

    activity.update(|s| s.walkthrough_job = true);
    assert!(
        activity
            .snapshot()
            .refuse_walkthrough_library("RustyWhisper")
            .unwrap()
            .contains("transcribed")
    );

    // busy_reasons priority order: recording, meeting, transcription, component install
    activity.update(|s| {
        s.meeting_active = true;
        s.component_installing = true;
    });
    assert_eq!(
        activity.snapshot().busy_reasons(),
        vec![
            "a recording",
            "a meeting",
            "transcription",
            "a component install"
        ]
    );

    // ShutdownPlan enforces CancelRoot < InterruptBackends < Persistence < Database and FIFO within step
    let mut plan = ShutdownPlan::new();
    plan.add(ShutdownStep::Database, "db", "DB close");
    plan.add(ShutdownStep::Persistence, "flush-1", "Flush");
    plan.add(ShutdownStep::CancelRoot, "abort-http", "");
    plan.add(ShutdownStep::Persistence, "flush-2", "Flush");
    plan.add(ShutdownStep::InterruptBackends, "interrupt-asr", "ASR");
    plan.add(ShutdownStep::BackupCoordinator, "backup-gate", "Backup");

    let report = plan.execute_with(|task| {
        if task.name == "interrupt-asr" {
            Err("worker busy".to_owned())
        } else {
            Ok(())
        }
    });
    assert_eq!(
        report.executed,
        vec![
            "backup-gate",
            "abort-http",
            "interrupt-asr",
            "flush-1",
            "flush-2",
            "db"
        ]
    );
    assert_eq!(report.warnings, vec!["ASR: worker busy"]);
    assert!(report.aborted_error.is_none());
    // Re-running an already-executed plan is a safe no-op
    assert!(plan.execute_with(|_| Ok(())).executed.is_empty());

    // Fatal step with empty failure_label aborts remaining steps immediately
    let mut fatal_plan = ShutdownPlan::new();
    fatal_plan.add(ShutdownStep::CancelRoot, "cancel", "");
    fatal_plan.add(ShutdownStep::Database, "db", "DB");
    let fatal_report = fatal_plan.execute_with(|_| Err("hard stop".to_owned()));
    assert_eq!(fatal_report.executed, vec!["cancel"]);
    assert_eq!(fatal_report.aborted_error.as_deref(), Some("hard stop"));
}

#[test]
fn setting_types_battery_aliases_clamping_and_unicode_cap_parity() {
    // Mirrors `tools/parity/cases/services.setting_types.py` (EDGES, INT_EXTRAS, TEXT_EXTRAS, JUNK).

    // 1. Legacy selected_model aliases -> "api", empty -> "parakeet", modern backends preserved.
    for (raw, expected) in [
        ("api_whisper", "api"),
        ("api_gpt4o", "api"),
        ("api_gpt4o_mini", "api"),
        ("", "parakeet"),
        ("local_whisper", "local_whisper"),
        ("parakeet_mlx", "parakeet_mlx"),
        ("parakeet", "parakeet"),
        ("remote", "remote"),
        ("api", "api"),
    ] {
        let s = AppSettings::from_json_str(&json!({ "selected_model": raw }).to_string())
            .expect("parse selected_model edge");
        assert_eq!(s.speech.selected_model, expected, "raw={raw:?}");
        s.validate().expect("selected_model edge validates");
    }

    // 2. Recording overlay look aliases & canonical values.
    for (raw, expected) in [
        ("live", RecordingOverlayLook::Ribbon),
        ("ribbon", RecordingOverlayLook::Ribbon),
        ("orb", RecordingOverlayLook::Pulse),
        ("pulse", RecordingOverlayLook::Pulse),
        ("bubbles", RecordingOverlayLook::Baitball),
        ("baitball", RecordingOverlayLook::Baitball),
        ("bars", RecordingOverlayLook::Bars),
    ] {
        let s = AppSettings::from_json_str(&json!({ "recording_overlay_look": raw }).to_string())
            .expect("parse overlay look");
        assert_eq!(s.appearance.recording_overlay_look, expected);
    }

    // 3. IntSetting clamping edges (INT_EXTRAS: 0, 1, 9, 10, 48, 49, 65535).
    for (raw, expected) in [
        (0u16, 10u16),
        (1, 10),
        (9, 10),
        (10, 10),
        (48, 48),
        (49, 48),
        (65535, 48),
    ] {
        let s =
            AppSettings::from_json_str(&json!({ "streaming_overlay_font_size": raw }).to_string())
                .expect("parse streaming font size");
        assert_eq!(s.appearance.streaming_overlay_font_size, expected);
        s.validate().expect("clamped font size validates");
    }

    // Unmigrated out-of-range font size is rejected by validate().
    let mut raw_font = AppSettings::default();
    raw_font.appearance.streaming_overlay_font_size = 9;
    assert!(matches!(
        raw_font.validate(),
        Err(CoreError::Validation { ref field, .. }) if field == "streaming_overlay_font_size"
    ));
    raw_font.appearance.streaming_overlay_font_size = 49;
    assert!(matches!(
        raw_font.validate(),
        Err(CoreError::Validation { ref field, .. }) if field == "streaming_overlay_font_size"
    ));

    // IntChoiceSetting edges: ui_font_scale and walkthrough_capture_delay fall back to default.
    for bad_scale in [0u16, 1, 9, 48, 49, 105, 65535] {
        let s = AppSettings::from_json_str(&json!({ "ui_font_scale": bad_scale }).to_string())
            .expect("parse invalid ui_font_scale");
        assert_eq!(s.appearance.ui_font_scale, 100);
    }
    for bad_delay in [4u16, 6, 9, 48, 65535] {
        let s = AppSettings::from_json_str(
            &json!({ "walkthrough_capture_delay": bad_delay }).to_string(),
        )
        .expect("parse invalid walkthrough_capture_delay");
        assert_eq!(s.walkthroughs.walkthrough_capture_delay, 0);
    }

    // Port validation bounds (1..=65535 valid, 0 invalid).
    for port in [1u16, 8767, 47821, 65535] {
        let s = AppSettings::from_json_str(
            &json!({ "mcp_port": port, "remote_host_port": port }).to_string(),
        )
        .expect("parse valid ports");
        s.validate().expect("valid port validates");
    }

    // 4. TEXT_EXTRAS: ASCII & Unicode whitespace trimming + 2000-code-point cap (NOT byte cap).
    let unicode_samples = [
        ("  hello  ", "hello"),
        ("\u{00a0}FrÉ \u{3000}", "FrÉ"),
        (" DEİ ", "DEİ"),
        ("ẞ", "ẞ"),
        ("  memo set  ", "memo set"),
        ("Two halves.", "Two halves."),
    ];
    for (raw, expected) in unicode_samples {
        let s = AppSettings::from_json_str(
            &json!({ "transcript_batch_custom_instructions": raw }).to_string(),
        )
        .expect("parse text extra");
        assert_eq!(s.ai.transcript_batch_custom_instructions, expected);
    }

    let ascii_over = "x".repeat(2050);
    let s_ascii = AppSettings::from_json_str(
        &json!({ "transcript_batch_custom_instructions": ascii_over }).to_string(),
    )
    .expect("parse 2050 ascii");
    assert_eq!(s_ascii.ai.transcript_batch_custom_instructions.len(), 2000);

    let multibyte_over = format!(" {} ", "é".repeat(2001));
    let s_multi = AppSettings::from_json_str(
        &json!({ "transcript_batch_custom_instructions": multibyte_over }).to_string(),
    )
    .expect("parse 2001 multibyte");
    assert_eq!(
        s_multi
            .ai
            .transcript_batch_custom_instructions
            .chars()
            .count(),
        2000
    );
    assert_eq!(
        s_multi.ai.transcript_batch_custom_instructions.len(),
        4000,
        "2000 two-byte 'é' code points must cap by scalar value, not UTF-8 bytes"
    );

    // 5. JUNK battery: a value of the wrong type reads as its default, as in OpenWhisper, and keeps
    // the settings beside it.
    for junk in [
        r#"{"minimize_tray": "yes"}"#,
        r#"{"mcp_port": -1}"#,
        r#"{"mcp_port": 65536}"#,
        r#"{"mcp_port": "8767"}"#,
        r#"{"streaming_overlay_font_size": "12"}"#,
        r#"{"recording_overlay_look": "garbage"}"#,
        r#"{"ui_theme": "garbage"}"#,
        r#"{"meeting_speaker_id_backend": "cloud"}"#,
    ] {
        let beside = junk.replacen('{', r#"{"dictation_active_language": "fr", "#, 1);
        let read = AppSettings::from_json_str(&beside).expect("readable settings");
        let mut expected = AppSettings::default();
        expected.speech.dictation_active_language = "fr".to_owned();
        assert_eq!(read, expected, "{junk}");
    }
}

#[test]
fn guided_setup_state_and_prior_data_layout_parity() {
    // Mirrors `tools/parity/cases/services.guided_setup.py` (_SETTINGS, save_state, _FILES).

    // Unset {} leaves guided_setup_state empty; valid states & arbitrary persisted tokens round-trip.
    let unset = AppSettings::from_json_str("{}").expect("unset settings");
    assert_eq!(unset.general.guided_setup_state, "");

    for state in [
        "pending",
        "started",
        "skipped",
        "completed",
        "existing",
        "",
        "Completed",
        "done",
        "bogus",
    ] {
        let raw = json!({
            "guided_setup_state": state,
            "ui_theme": "light",
            "selected_model": "parakeet",
        })
        .to_string();
        let parsed = AppSettings::from_json_str(&raw).expect("parse guided_setup_state");
        parsed.validate().expect("guided setup settings validate");
        assert_eq!(parsed.general.guided_setup_state, state);
        assert_eq!(parsed.appearance.ui_theme, UiTheme::Light);

        let serialized = parsed.to_json_string_pretty().expect("serialize");
        let reparsed = AppSettings::from_json_str(&serialized).expect("reparse");
        assert_eq!(reparsed.general.guided_setup_state, state);
    }

    // Broken JSON fails cleanly without panicking.
    assert!(matches!(
        AppSettings::from_json_str("broken JSON"),
        Err(CoreError::Serialization(_))
    ));

    // Prior-data file layout matches OpenWhisper & legacy FioriVoce identity mapping (PINS.note).
    let env = MapEnv::new().with_var("OPENWHISPER_DATA_DIR", "/tmp/ow-guided-setup");
    let ow_paths = AppPaths::resolve(AppIdentity::openwhisper(), &env, TargetOs::Linux);
    assert_eq!(
        ow_paths
            .database_file()
            .file_name()
            .and_then(|n| n.to_str()),
        Some("openwhisper.db")
    );
    assert_eq!(
        ow_paths
            .settings_file()
            .file_name()
            .and_then(|n| n.to_str()),
        Some("openwhisper_settings.json")
    );
    assert_eq!(
        ow_paths
            .scratchpad_file()
            .file_name()
            .and_then(|n| n.to_str()),
        Some("scratchpad.txt")
    );
    assert_eq!(
        ow_paths.recordings_dir.file_name().and_then(|n| n.to_str()),
        Some("recordings")
    );
    assert_eq!(
        ow_paths.meetings_dir.file_name().and_then(|n| n.to_str()),
        Some("meetings")
    );

    let legacy_env = MapEnv::new().with_var("FIORIVOCE_DATA_DIR", "/tmp/fv-guided-setup");
    let fv_paths = AppPaths::resolve(
        AppIdentity::fiorivoce_legacy(),
        &legacy_env,
        TargetOs::Linux,
    );
    assert_eq!(
        fv_paths
            .database_file()
            .file_name()
            .and_then(|n| n.to_str()),
        Some("fiorivoce.db")
    );
}

#[test]
fn meeting_rerun_settings_speech_source_and_speaker_pass_parity() {
    // Mirrors `tools/parity/cases/services.meeting_rerun.py` (_SETTINGS cases + remote route pins).

    // 1. Default settings: auto language, local speaker pass, local parakeet-v3, no consents.
    let s0 = AppSettings::from_json_str("{}").expect("s0");
    assert_eq!(s0.meetings.meeting_language, "auto");
    assert!(!s0.meetings.meeting_redecode_coverage_guard);
    assert!(!s0.privacy.meeting_audio_upload_consent_given);
    assert_eq!(
        s0.effective_meeting_speaker_id_backend(),
        MeetingSpeakerIdBackend::Local
    );
    let speech0 = catalog::resolve_meeting_speech(&s0);
    assert_eq!(speech0.source, MeetingAsrSource::Local);
    assert_eq!(speech0.model_key, "parakeet-v3");
    assert_eq!(speech0.remote_host_fingerprint, None);

    // 2. German + coverage guard + upload consent + speaker ID off.
    let s1 = AppSettings::from_json_str(
        &json!({
            "meeting_language": "de",
            "meeting_redecode_coverage_guard": true,
            "meeting_audio_upload_consent_given": true,
            "meeting_speaker_id_backend": "off"
        })
        .to_string(),
    )
    .expect("s1");
    assert_eq!(s1.meetings.meeting_language, "de");
    assert!(s1.meetings.meeting_redecode_coverage_guard);
    assert!(s1.privacy.meeting_audio_upload_consent_given);
    assert_eq!(
        s1.effective_meeting_speaker_id_backend(),
        MeetingSpeakerIdBackend::Off
    );

    // 3. Whitespace-padded uppercase language + stored "openai" speaker backend reads as Local
    // (a10-openai-speakers-read-local / services.meeting_rerun.py post-shutdown pin).
    let s2 = AppSettings::from_json_str(
        &json!({
            "meeting_language": " FR ",
            "meeting_speaker_id_backend": "openai",
            "meeting_audio_upload_consent_given": true
        })
        .to_string(),
    )
    .expect("s2");
    assert_eq!(s2.meetings.meeting_language, "fr");
    assert_eq!(
        s2.meetings.meeting_speaker_id_backend,
        MeetingSpeakerIdBackend::OpenAi
    );
    assert_eq!(
        s2.effective_meeting_speaker_id_backend(),
        MeetingSpeakerIdBackend::Local
    );

    // 4. Dictation parakeet model selection propagates when meeting_speech_separate is false.
    let s4 = AppSettings::from_json_str(
        &json!({
            "selected_model": "parakeet",
            "local_asr_models": { "parakeet": "orukeet-v0.1" }
        })
        .to_string(),
    )
    .expect("s4");
    let speech4 = catalog::resolve_meeting_speech(&s4);
    assert_eq!(speech4.source, MeetingAsrSource::Local);
    assert_eq!(speech4.model_key, "orukeet-v0.1");

    // 5. Separate meeting speech model overrides dictation model while remaining Local.
    let s5 = AppSettings::from_json_str(
        &json!({
            "meeting_speech_separate": true,
            "meeting_asr_model": "orukeet-v0.1"
        })
        .to_string(),
    )
    .expect("s5");
    let speech5 = catalog::resolve_meeting_speech(&s5);
    assert_eq!(speech5.source, MeetingAsrSource::Local);
    assert_eq!(speech5.model_key, "orukeet-v0.1");

    // 6. Remote meeting speech requires separate=true + source=remote + non-empty fingerprint.
    let mut s_remote = AppSettings::from_json_str(
        &json!({
            "meeting_speech_separate": true,
            "meeting_asr_source": "remote",
            "meeting_asr_model": "parakeet-v3",
            "meeting_remote_fingerprint": " AB:CD ",
            "meeting_audio_upload_consent_given": true,
            "meeting_cloud_consent_given": true
        })
        .to_string(),
    )
    .expect("s_remote");
    let resolved_remote = catalog::resolve_meeting_speech(&s_remote);
    assert_eq!(resolved_remote.source, MeetingAsrSource::Remote);
    assert_eq!(resolved_remote.model_key, "parakeet-v3");
    assert_eq!(
        resolved_remote.remote_host_fingerprint.as_deref(),
        Some("AB:CD")
    );

    // Without separate=true, remote speech NEVER activates implicitly (a10-meeting-speech-stays-local).
    let mut s_no_sep = s_remote.clone();
    s_no_sep.meetings.meeting_speech_separate = false;
    assert_eq!(
        catalog::resolve_meeting_speech(&s_no_sep).source,
        MeetingAsrSource::Local
    );

    // sanitize_for_restore strips remote fingerprint and cloud/audio consents (amendment 16).
    s_remote.sanitize_for_restore();
    assert!(s_remote.meetings.meeting_remote_fingerprint.is_empty());
    assert!(!s_remote.privacy.meeting_audio_upload_consent_given);
    assert!(!s_remote.privacy.meeting_cloud_consent_given);
    assert_eq!(
        catalog::resolve_meeting_speech(&s_remote).source,
        MeetingAsrSource::Local
    );
}

#[test]
fn meeting_agent_route_settings_and_record_persistence_parity() {
    // Mirrors `tools/parity/cases/services.meeting_agent_route.py` settings & stored record vectors.

    // 1. Installed agent cores with and without per-agent model overrides.
    let codex = AppSettings::from_json_str(
        &json!({
            "meeting_agent_core": "codex",
            "meeting_agent_models": { "codex": "gpt-6-sol", "bogus": "x" }
        })
        .to_string(),
    )
    .expect("codex route settings");
    codex.validate().expect("codex validates");
    assert_eq!(codex.meetings.meeting_agent_core, "codex");
    assert_eq!(
        codex.meetings.meeting_agent_models.get("codex"),
        Some(&json!("gpt-6-sol"))
    );

    let claude =
        AppSettings::from_json_str(&json!({ "meeting_agent_core": "claude_code" }).to_string())
            .expect("claude_code route settings");
    assert_eq!(claude.meetings.meeting_agent_core, "claude_code");
    assert!(claude.meetings.meeting_agent_models.is_empty());

    let opencode_cli = AppSettings::from_json_str(
        &json!({
            "meeting_agent_core": "opencode_cli",
            "meeting_agent_models": { "opencode_cli": " prov/fast " }
        })
        .to_string(),
    )
    .expect("opencode_cli route settings");
    assert_eq!(opencode_cli.meetings.meeting_agent_core, "opencode_cli");
    assert_eq!(
        opencode_cli
            .meetings
            .meeting_agent_models
            .get("opencode_cli"),
        Some(&json!(" prov/fast "))
    );

    // 2. Built-in loop cores: "pi", "opencode", retired "direct" -> "pi", unset -> "pi", "unknown" kept.
    for (raw_core, expected_core) in [
        (Some("pi"), "pi"),
        (Some("opencode"), "opencode"),
        (Some("direct"), "pi"),
        (Some("unknown"), "unknown"),
        (None, "pi"),
    ] {
        let mut payload = json!({
            "meeting_llm_provider": "openrouter",
            "meeting_llm_model": "deepseek/current",
        });
        if let Some(core) = raw_core {
            payload["meeting_agent_core"] = json!(core);
        }
        let s = AppSettings::from_json_str(&payload.to_string()).expect("parse built-in route");
        s.validate().expect("built-in route validates");
        assert_eq!(
            s.meetings.meeting_agent_core, expected_core,
            "raw_core={raw_core:?}"
        );
        assert_eq!(s.meetings.meeting_llm_provider, "openrouter");
        assert_eq!(s.meetings.meeting_llm_model, "deepseek/current");
    }

    // Empty settings default to built-in "pi" on OpenRouter free tier.
    let empty = AppSettings::from_json_str("{}").expect("empty route settings");
    assert_eq!(empty.meetings.meeting_agent_core, "pi");
    assert_eq!(empty.meetings.meeting_llm_provider, "openrouter");
    assert_eq!(empty.meetings.meeting_llm_model, "openrouter/free");

    // 3. Stored MeetingRecord preserves agent_provider / agent_model for re-runs.
    let stored = MeetingRecord {
        id: "m1".to_owned(),
        meeting_number: Some(7),
        title: "Architecture Sync".to_owned(),
        status: MeetingState::Ended,
        started_at: "2026-12-15T10:00:00Z".to_owned(),
        ended_at: Some("2026-12-15T10:30:00Z".to_owned()),
        paused_total_s: 12.5,
        cloud_enabled: true,
        asr_model: Some("parakeet-v3".to_owned()),
        agent_provider: Some("opencode_cli".to_owned()),
        agent_model: Some("prov/fast".to_owned()),
        spool_dir: "meetings/m1".to_owned(),
        state_seq: 9,
        origin_device_id: None,
        origin_device_name: None,
    };
    let encoded = serde_json::to_string(&stored).expect("serialize meeting record");
    let decoded: MeetingRecord =
        serde_json::from_str(&encoded).expect("deserialize meeting record");
    assert_eq!(decoded, stored);
    assert_eq!(decoded.formatted_ref(), "M-007");

    let unnumbered = MeetingRecord {
        meeting_number: None,
        agent_provider: None,
        agent_model: None,
        ..stored.clone()
    };
    assert_eq!(unnumbered.formatted_ref(), "");

    let remote_copy = MeetingRecord {
        origin_device_id: Some("peer-1".to_owned()),
        origin_device_name: Some("Workstation".to_owned()),
        ..stored
    };
    assert_eq!(remote_copy.formatted_ref(), "");
}

#[test]
fn diagnostics_paths_failure_events_and_error_contracts_parity() {
    // Mirrors `ow-core` contracts backing `tools/parity/cases/services.diagnostics.py`.

    // 1. AppInfo populates product identity, version, and current platform cleanly.
    let info = AppInfo::current();
    assert_eq!(info.name, "RustyWhisper");
    assert!(!info.version.is_empty());
    assert!(!info.platform.is_empty());

    // 2. Diagnostics log/data/lease/restore paths resolve per-OS with env overrides
    // (a01-no-checkout-data-root).
    let linux_env = MapEnv::new()
        .with_var("HOME", "/home/alice")
        .with_var("XDG_DATA_HOME", "/var/lib/alice-data");
    let linux_paths = AppPaths::resolve(AppIdentity::openwhisper(), &linux_env, TargetOs::Linux);
    assert_eq!(
        linux_paths.log_file().file_name().and_then(|n| n.to_str()),
        Some("openwhisper.log")
    );
    assert_eq!(
        linux_paths.env_file().file_name().and_then(|n| n.to_str()),
        Some(".env")
    );
    assert_eq!(
        linux_paths
            .lease_file()
            .file_name()
            .and_then(|n| n.to_str()),
        Some(".openwhisper-data.lock")
    );
    assert!(
        linux_paths
            .data_dir
            .to_string_lossy()
            .contains("/var/lib/alice-data")
    );

    let win_env = MapEnv::new()
        .with_var("APPDATA", r"C:\Users\Alice\AppData\Roaming")
        .with_var("LOCALAPPDATA", r"C:\Users\Alice\AppData\Local");
    let win_paths = AppPaths::resolve(AppIdentity::openwhisper(), &win_env, TargetOs::Windows);
    assert_eq!(
        win_paths.log_file().file_name().and_then(|n| n.to_str()),
        Some("openwhisper.log")
    );
    assert!(win_paths.restore_dir().ends_with(".openwhisper-restore"));

    // 3. Failure & gap event taxonomy: structured kinds without raw paths, strict replay/public rules.
    let failed = AppEvent::TranscriptionFailed {
        job_id: JobId::new("job-99"),
        error: TranscriptionFailureKind::Refused,
        message: Some("Meeting Mode is active".to_owned()),
    };
    assert_eq!(failed.event_type(), "transcription.failed");
    assert!(failed.is_replayable());
    assert!(failed.is_public_automation_event());
    let failed_json = serde_json::to_value(&failed).expect("serialize TranscriptionFailed");
    assert_eq!(failed_json["type"], "transcription.failed");
    assert_eq!(failed_json["data"]["error"], "refused");

    let preview = AppEvent::TranscriptionPreview {
        job_id: JobId::new("job-99"),
        text: "partial".to_owned(),
        is_final: false,
    };
    assert_eq!(preview.event_type(), "transcription.preview");
    assert!(!preview.is_replayable());
    assert!(preview.is_public_automation_event());

    let gap = AppEvent::EventsGap {
        missed_from_seq: 42,
        reason: EventsGapReason::Evicted,
    };
    assert_eq!(gap.event_type(), "events.gap");
    assert!(!gap.is_replayable());
    assert!(!gap.is_public_automation_event());

    let audio_lvl = AppEvent::AudioLevel {
        rms_db: -24.0,
        peak: 0.4,
    };
    assert_eq!(audio_lvl.event_type(), "internal.audio_level");
    assert!(!audio_lvl.is_replayable());
    assert!(!audio_lvl.is_public_automation_event());

    // 4. Structured CoreError diagnostics formatting.
    let val_err = CoreError::validation("mcp_port", "must be between 1 and 65535");
    assert!(val_err.to_string().contains("mcp_port"));
    let ref_err = CoreError::refused("backup", "recording in progress");
    assert!(ref_err.to_string().contains("backup"));
}

#[test]
fn services_gpu_info_short_name_and_format_gb_golden_vectors() {
    use ow_core::{NvidiaGpu, format_gb};

    // Exact 12 short_name cases from tools/parity/cases/services.gpu_info.py
    let short_name_cases = [
        ("NVIDIA GeForce GTX 1050 Ti", "GTX 1050 Ti"),
        ("NVIDIA GeForce RTX 2060", "RTX 2060"),
        ("NVIDIA RTX A4000", "RTX A4000"),
        ("Quadro RTX 4000", "RTX 4000"),
        ("NVIDIA Quadro P2000", "P2000"),
        ("GeForce GTX 980", "GTX 980"),
        ("GeForce NVIDIA GTX", "NVIDIA GTX"),
        ("Tesla T4", "Tesla T4"),
        ("NVIDIA ", "NVIDIA "),
        ("NVIDIA GeForce ", "NVIDIA GeForce "),
        ("", ""),
        ("NVIDIA TITAN V", "TITAN V"),
    ];
    for (name, expected) in short_name_cases {
        let gpu = NvidiaGpu::new(name, 0, None);
        assert_eq!(
            gpu.short_name(),
            expected,
            "short_name mismatch for {name:?}"
        );
        assert_eq!(gpu.to_info().short_name(), expected);
    }

    // Exact 12 format_gb cases from tools/parity/cases/services.gpu_info.py
    let format_gb_cases = [
        (0_u64, "0.0 GB"),
        (1, "0.0 GB"),
        (512, "0.5 GB"),
        (1024, "1.0 GB"),
        (4096, "4.0 GB"),
        (6144, "6.0 GB"),
        (6195, "6.0 GB"),
        (11264, "11.0 GB"),
        (24576, "24.0 GB"),
        (1536, "1.5 GB"),
        (1075, "1.0 GB"),
        (1126, "1.1 GB"),
    ];
    for (mib, expected) in format_gb_cases {
        assert_eq!(format_gb(mib), expected, "format_gb mismatch for {mib}");
    }
}

#[test]
fn services_local_asr_catalog_full_grid_golden_vectors() {
    use std::collections::BTreeSet;

    use ow_core::{NvidiaGpuInfo, gpu_runtime_offer, missing_runtime};

    let platforms = [
        PlatformTag::WinAmd64,
        PlatformTag::LinuxX86_64,
        PlatformTag::LinuxAarch64,
        PlatformTag::DarwinArm64,
        PlatformTag::DarwinX86_64,
    ];
    let installed_sets: &[&[&str]] = &[
        &[],
        &[component_id::ASR_NVIDIA_CPU],
        &[component_id::ASR_NVIDIA_CUDA],
        &[component_id::ASR_NVIDIA_CPU, component_id::ASR_NVIDIA_CUDA],
        &[
            component_id::ASR_NVIDIA_CPU,
            component_id::ASR_NVIDIA_VULKAN,
        ],
        &[component_id::ASR_NVIDIA_VULKAN],
        &[component_id::ASR_NVIDIA_CPU, component_id::ASR_NVIDIA_METAL],
    ];
    let gpus: &[Option<NvidiaGpuInfo>] = &[
        None,
        Some(NvidiaGpuInfo {
            name: "NVIDIA GeForce RTX 2060".to_owned(),
            compute_capability: Some((7, 5)),
        }),
        Some(NvidiaGpuInfo {
            name: "NVIDIA GeForce GTX 1050 Ti".to_owned(),
            compute_capability: Some((6, 1)),
        }),
        Some(NvidiaGpuInfo {
            name: "NVIDIA GeForce GTX 1050 Ti".to_owned(),
            compute_capability: None,
        }),
    ];

    let make_host =
        |platform: PlatformTag, installed: &[&str], gpu: &Option<NvidiaGpuInfo>| HostCapabilities {
            platform: Some(platform),
            installed_components: installed
                .iter()
                .map(|s| (*s).to_owned())
                .collect::<BTreeSet<_>>(),
            nvidia_gpu: gpu.clone(),
            ..HostCapabilities::default()
        };

    // 1. nvidia_gpu_runtime: 5 platforms x 4 GPUs = 20 cases
    for &platform in &platforms {
        for gpu in gpus {
            let host = make_host(platform, &[], gpu);
            let expected = if platform == PlatformTag::LinuxX86_64
                && gpu
                    .as_ref()
                    .and_then(|g| g.compute_capability)
                    .is_some_and(|c| c < (7, 5))
            {
                component_id::ASR_NVIDIA_VULKAN
            } else {
                component_id::ASR_NVIDIA_CUDA
            };
            assert_eq!(catalog::nvidia_gpu_runtime(&host), expected);
        }
    }

    // 2. resolve_runtime: full 840-case grid (2 backends x 3 requested x 5 platforms x 7 installed x 4 GPUs)
    let mut resolve_count = 0usize;
    for backend in ["parakeet", "nemotron"] {
        for requested in ["auto", "cpu", "cuda"] {
            for &platform in &platforms {
                for &installed in installed_sets {
                    for gpu in gpus {
                        let host = make_host(platform, installed, gpu);
                        let res = catalog::resolve_runtime(backend, requested, &host)
                            .expect("resolve_runtime");
                        resolve_count += 1;

                        let (exp_comp, exp_dev) = if platform == PlatformTag::DarwinArm64 {
                            if requested == "cpu"
                                || (requested == "auto"
                                    && host.is_installed(component_id::ASR_NVIDIA_CPU)
                                    && !host.is_installed(component_id::ASR_NVIDIA_METAL))
                            {
                                (component_id::ASR_NVIDIA_CPU, "cpu")
                            } else {
                                (component_id::ASR_NVIDIA_METAL, "metal")
                            }
                        } else if requested == "cpu" {
                            (component_id::ASR_NVIDIA_CPU, "cpu")
                        } else if requested == "cuda" {
                            (catalog::nvidia_gpu_runtime(&host), "cuda")
                        } else if gpu.is_some() {
                            let gpu_rt = catalog::nvidia_gpu_runtime(&host);
                            if host.is_installed(gpu_rt) {
                                (gpu_rt, "cuda")
                            } else {
                                (component_id::ASR_NVIDIA_CPU, "cpu")
                            }
                        } else {
                            (component_id::ASR_NVIDIA_CPU, "cpu")
                        };

                        assert_eq!(
                            (res.component_id.as_str(), res.device.as_str()),
                            (exp_comp, exp_dev),
                            "resolve_runtime mismatch for ({backend}, {requested}, {platform:?}, {installed:?}, {gpu:?})"
                        );
                    }
                }
            }
        }
    }
    assert_eq!(resolve_count, 840);

    // 3. missing_runtime: 3 models x 3 settings x 5 platforms x 4 installed x 3 GPUs = 540 cases
    let device_settings = |dev: Option<&str>| {
        let mut s = AppSettings::default();
        if let Some(d) = dev {
            s.speech
                .local_asr_devices
                .insert("parakeet".to_owned(), d.to_owned());
        }
        s
    };
    let settings_variants = [
        device_settings(None),
        device_settings(Some("cpu")),
        device_settings(Some("cuda")),
    ];
    let mut missing_count = 0usize;
    for model in ["parakeet-v3", "orukeet-v0.1", "turbo"] {
        for settings in &settings_variants {
            for &platform in &platforms {
                for &installed in &installed_sets[..4] {
                    for gpu in &gpus[..3] {
                        let host = make_host(platform, installed, gpu);
                        let got = missing_runtime(model, settings, &host);
                        missing_count += 1;

                        if model == "turbo" {
                            // Whisper runs on transcribe.cpp here, wherever that is published.
                            let runtime = component_id::ASR_TRANSCRIBE;
                            let published = catalog::component_is_published(runtime, platform);
                            assert_eq!(got, published.then_some(runtime));
                            continue;
                        }
                        if platform == PlatformTag::LinuxAarch64 {
                            assert_eq!(got, None);
                            continue;
                        }
                        let req = catalog::selected_device_for_backend(settings, "parakeet");
                        let resolved =
                            catalog::resolve_runtime("parakeet", &req, &host).expect("resolve");
                        let expected = if host.is_installed(&resolved.component_id)
                            || !catalog::component_is_published(&resolved.component_id, platform)
                        {
                            None
                        } else {
                            Some(resolved.component_id.as_str())
                        };
                        assert_eq!(
                            got, expected,
                            "missing_runtime mismatch for ({model}, {req}, {platform:?}, {installed:?}, {gpu:?})"
                        );
                    }
                }
            }
        }
    }
    assert_eq!(missing_count, 540);

    // 4. gpu_runtime_offer: 3 models x 3 settings x 5 platforms x 7 installed x 4 GPUs x 2 vulkan = 2520 cases
    let mut offer_count = 0usize;
    for model in ["parakeet-v3", "orukeet-v0.1", "turbo"] {
        for settings in &settings_variants {
            for &platform in &platforms {
                for &installed in installed_sets {
                    for gpu in gpus {
                        for vulkan_loader in [true, false] {
                            let host = make_host(platform, installed, gpu);
                            let got = gpu_runtime_offer(model, settings, &host, vulkan_loader);
                            offer_count += 1;

                            let expected = if model == "turbo"
                                || platform == PlatformTag::DarwinArm64
                                || catalog::selected_device_for_backend(settings, "parakeet")
                                    != "auto"
                                || host.is_installed(component_id::ASR_NVIDIA_CPU)
                            {
                                None
                            } else if let Some(g) = gpu {
                                let rt = catalog::nvidia_gpu_runtime(&host);
                                let eligible = if rt == component_id::ASR_NVIDIA_VULKAN {
                                    vulkan_loader
                                } else {
                                    g.compute_capability.is_some_and(|c| c >= (7, 5))
                                };
                                if eligible
                                    && !host.is_installed(rt)
                                    && catalog::component_is_published(rt, platform)
                                {
                                    Some(rt)
                                } else {
                                    None
                                }
                            } else {
                                None
                            };

                            assert_eq!(
                                got, expected,
                                "gpu_runtime_offer mismatch for ({model}, {platform:?}, {installed:?}, {gpu:?}, vulkan={vulkan_loader})"
                            );
                        }
                    }
                }
            }
        }
    }
    assert_eq!(offer_count, 2520);

    // 5. selected_model & selected_device edge cases from tools/parity/cases/services.local_asr.catalog.py
    let default_s = AppSettings::default();
    assert_eq!(
        catalog::selected_model_for_backend(&default_s, "parakeet").unwrap(),
        "parakeet-v3"
    );
    let mut cross_family = AppSettings::default();
    cross_family
        .speech
        .local_asr_models
        .insert("parakeet".to_owned(), "turbo".to_owned());
    assert_eq!(
        catalog::selected_model_for_backend(&cross_family, "parakeet").unwrap(),
        "parakeet-v3"
    );
    for backend in [
        "parakeet",
        "nemotron",
        "qwen_asr",
        "moonshine",
        "parakeet_mlx",
    ] {
        let mut s = AppSettings::default();
        s.speech
            .local_asr_devices
            .insert(backend.to_owned(), "CUDA".to_owned());
        let expected_invalid = if backend == "moonshine" {
            "cpu"
        } else {
            "auto"
        };
        assert_eq!(
            catalog::selected_device_for_backend(&s, backend),
            expected_invalid
        );
    }
}

#[test]
fn services_local_asr_cache_is_cached_golden_vectors() {
    use std::collections::BTreeMap;

    use ow_core::{ModelCacheFileSpec, ModelCacheSpec, is_cached};

    let spec = ModelCacheSpec {
        repo: "test/model".to_owned(),
        revision: "pinned".to_owned(),
        files: vec![
            ModelCacheFileSpec {
                name: "weights.gguf".to_owned(),
                url: "https://example.invalid/weights.gguf".to_owned(),
                sha256: "ab".repeat(32),
                size_bytes: 14,
            },
            ModelCacheFileSpec {
                name: "notes.txt".to_owned(),
                url: "https://example.invalid/notes.txt".to_owned(),
                sha256: "cd".repeat(32),
                size_bytes: 3,
            },
        ],
    };

    let exact = serde_json::to_string(&spec).expect("serialize spec");
    let reordered = json!({
        "files": spec.files,
        "revision": "pinned",
        "repo": "test/model",
    })
    .to_string();
    let indented = serde_json::to_string_pretty(&spec).expect("pretty spec");
    let mut other_sha_spec = spec.clone();
    other_sha_spec.files[0].sha256 = "ef".repeat(32);
    let other_sha = serde_json::to_string(&other_sha_spec).expect("other sha");
    let float_size = exact.replace("\"size_bytes\":14", "\"size_bytes\":14.0");
    let mut extra_key_val = serde_json::to_value(&spec).expect("value");
    extra_key_val
        .as_object_mut()
        .unwrap()
        .insert("extra".to_owned(), json!(1));
    let extra_key = extra_key_val.to_string();

    let sizes = |pairs: &[(&str, u64)]| -> BTreeMap<String, u64> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect()
    };
    let full = sizes(&[("weights.gguf", 14), ("notes.txt", 3)]);

    type CacheCase<'a> = (Option<&'a str>, BTreeMap<String, u64>, bool, &'a str);

    // All 15 cases from tools/parity/cases/services.local_asr.cache.py
    let cases: Vec<CacheCase<'_>> = vec![
        (None, full.clone(), false, "missing installed.json"),
        (Some(&exact), full.clone(), true, "exact match"),
        (
            Some(&exact),
            sizes(&[("weights.gguf", 14)]),
            false,
            "missing second file",
        ),
        (
            Some(&exact),
            sizes(&[("weights.gguf", 13), ("notes.txt", 3)]),
            false,
            "truncated file",
        ),
        (
            Some(&exact),
            sizes(&[("weights.gguf", 15), ("notes.txt", 3)]),
            false,
            "oversized file",
        ),
        (
            Some(&exact),
            sizes(&[("weights.gguf", 14), ("notes.txt", 3), ("extra.bin", 9)]),
            true,
            "extra file allowed",
        ),
        (Some(&reordered), full.clone(), true, "reordered keys"),
        (Some(&indented), full.clone(), true, "indented json"),
        (Some(&other_sha), full.clone(), false, "different sha256"),
        (
            Some(&float_size),
            full.clone(),
            true,
            "float size 14.0 == 14",
        ),
        (Some(""), full.clone(), false, "empty json"),
        (Some("{oops"), full.clone(), false, "malformed json"),
        (Some("[]"), full.clone(), false, "array json"),
        (Some("null"), full.clone(), false, "null json"),
        (Some(&extra_key), full.clone(), false, "extra top-level key"),
    ];

    for (installed_json, file_sizes, expected, label) in cases {
        assert_eq!(
            is_cached(installed_json, &file_sizes, &spec),
            expected,
            "is_cached case failed: {label}"
        );
    }
}

#[test]
fn services_hf_access_coordinator_errors_and_sizes_golden_vectors() {
    use ow_core::{
        AccessDecision, DownloadErrorLink, HfAccessPolicy, HuggingFaceAccessCoordinator,
        describe_model_download_error, format_download_size, is_hf_hub_offline,
    };

    // 1. evaluate_access full 216-case grid (2 cached x 9 envs x 2 grants x 3 policies x 2 advisory)
    let envs: &[Option<&str>] = &[
        None,
        Some(""),
        Some("0"),
        Some("1"),
        Some(" TRUE "),
        Some("on"),
        Some("Yes"),
        Some("false"),
        Some("offline"),
    ];
    let policies = [
        HfAccessPolicy::Ask,
        HfAccessPolicy::Always,
        HfAccessPolicy::Never,
    ];
    let mut eval_count = 0usize;
    for cached in [false, true] {
        for &env in envs {
            for grant in [false, true] {
                for policy in policies {
                    for advisory in [false, true] {
                        let coord = HuggingFaceAccessCoordinator::new();
                        if grant {
                            coord.grant_once("parakeet-v3");
                        }
                        let first =
                            coord.evaluate_access("parakeet-v3", cached, env, policy, !advisory);
                        let second =
                            coord.evaluate_access("parakeet-v3", cached, env, policy, true);
                        eval_count += 1;

                        let offline = is_hf_hub_offline(env);
                        let exp_first = if cached {
                            AccessDecision::LoadCached
                        } else if offline {
                            AccessDecision::BlockedByEnv
                        } else if grant || policy == HfAccessPolicy::Always {
                            AccessDecision::DownloadAllowed
                        } else {
                            AccessDecision::NeedsConsent
                        };
                        let exp_second = if cached {
                            AccessDecision::LoadCached
                        } else if offline {
                            AccessDecision::BlockedByEnv
                        } else if (grant && advisory) || policy == HfAccessPolicy::Always {
                            AccessDecision::DownloadAllowed
                        } else {
                            AccessDecision::NeedsConsent
                        };

                        assert_eq!(
                            (first, second),
                            (exp_first, exp_second),
                            "evaluate_access mismatch for (cached={cached}, env={env:?}, grant={grant}, policy={policy:?}, advisory={advisory})"
                        );
                    }
                }
            }
        }
    }
    assert_eq!(eval_count, 216);

    // 2. Request slot deduplication & claim_batch
    let coord = HuggingFaceAccessCoordinator::new();
    assert!(coord.begin_request("parakeet-v3"));
    assert!(!coord.begin_request("parakeet-v3"));
    assert_eq!(coord.requests_in_flight(), 1);
    let claimed = coord.claim_batch(
        &["parakeet-v3", "orukeet-v0.1", "orukeet-v0.1", "cached-one"],
        |m| m == "cached-one",
    );
    assert_eq!(claimed, vec!["orukeet-v0.1".to_owned()]);
    assert_eq!(coord.requests_in_flight(), 2);
    coord.end_request("parakeet-v3");
    coord.end_request("orukeet-v0.1");
    assert_eq!(coord.requests_in_flight(), 0);

    // 3. describe_model_download_error: all 23 cases from tools/parity/cases/services.hf_access.py
    let offline_msg = "Couldn't reach the download server for 'parakeet-v3'. Check the internet connection, then retry in Downloads.";
    let disk_714_msg = "Not enough disk space for 'parakeet-v3' (about 714 MB). Free up space, then retry in Downloads.";
    let canceled_msg = "Download of 'parakeet-v3' was canceled.";
    let generic_msg =
        "Couldn't download 'parakeet-v3' (details in openwhisper.log). Retry in Downloads.";

    let mut deep9: Vec<DownloadErrorLink> =
        (0..8).map(|_| DownloadErrorLink::text("link")).collect();
    deep9.push(DownloadErrorLink::text("canceled"));
    let mut deep8: Vec<DownloadErrorLink> =
        (0..7).map(|_| DownloadErrorLink::text("link")).collect();
    deep8.push(DownloadErrorLink::text("canceled"));

    let error_cases: Vec<(&str, Vec<DownloadErrorLink>, &str)> = vec![
        (
            "parakeet-v3",
            vec![DownloadErrorLink::text(
                "[Errno -3] Temporary failure in name resolution",
            )],
            offline_msg,
        ),
        (
            "parakeet-v3",
            vec![DownloadErrorLink::text(
                "[WinError 11001] getaddrinfo failed",
            )],
            offline_msg,
        ),
        (
            "parakeet-v3",
            vec![DownloadErrorLink::text(
                "Could not reach the download server (timed out).",
            )],
            offline_msg,
        ),
        (
            "parakeet-v3",
            vec![DownloadErrorLink::os(
                "Network is unreachable",
                Some(101),
                None,
            )],
            offline_msg,
        ),
        (
            "parakeet-v3",
            vec![DownloadErrorLink::text(
                "[Errno 28] No space left on device",
            )],
            disk_714_msg,
        ),
        (
            "parakeet-v3",
            vec![DownloadErrorLink::os(
                "No space left on device",
                Some(28),
                None,
            )],
            disk_714_msg,
        ),
        (
            "parakeet-v3",
            vec![DownloadErrorLink::os(
                "There is not enough space on the disk",
                None,
                Some(112),
            )],
            disk_714_msg,
        ),
        (
            "parakeet-v3",
            vec![DownloadErrorLink::text("HTTP 500")],
            generic_msg,
        ),
        (
            "parakeet-v3",
            vec![DownloadErrorLink::text("Model download canceled")],
            canceled_msg,
        ),
        (
            "parakeet-v3",
            vec![DownloadErrorLink::text("Download cancelled by the user")],
            canceled_msg,
        ),
        (
            "parakeet-v3",
            vec![
                DownloadErrorLink::text("wrapper"),
                DownloadErrorLink::network("refused"),
            ],
            offline_msg,
        ),
        (
            "parakeet-v3",
            vec![
                DownloadErrorLink::text("wrapper"),
                DownloadErrorLink::network("timed out"),
            ],
            offline_msg,
        ),
        (
            "parakeet-v3",
            vec![
                DownloadErrorLink::text("wrapper"),
                DownloadErrorLink::network("getaddrinfo failed"),
            ],
            offline_msg,
        ),
        (
            "parakeet-v3",
            vec![
                DownloadErrorLink::text("wrapper"),
                DownloadErrorLink::network("reset"),
            ],
            offline_msg,
        ),
        (
            "parakeet-v3",
            vec![
                DownloadErrorLink::text("canceled"),
                DownloadErrorLink::os("No space left on device", Some(28), None),
            ],
            canceled_msg,
        ),
        (
            "parakeet-v3",
            vec![
                DownloadErrorLink::os("No space left on device", Some(28), None),
                DownloadErrorLink::network("timed out"),
            ],
            disk_714_msg,
        ),
        (
            "parakeet-v3",
            vec![DownloadErrorLink::text("Max retries exceeded with url")],
            offline_msg,
        ),
        (
            "parakeet-v3",
            vec![DownloadErrorLink::os("Permission denied", Some(13), None)],
            generic_msg,
        ),
        ("parakeet-v3", deep9, generic_msg),
        ("parakeet-v3", deep8, canceled_msg),
        (
            "orukeet-v0.1",
            vec![DownloadErrorLink::os(
                "No space left on device",
                Some(28),
                None,
            )],
            "Not enough disk space for 'orukeet-v0.1' (about 714 MB). Free up space, then retry in Downloads.",
        ),
        (
            "unknown-model",
            vec![DownloadErrorLink::os(
                "No space left on device",
                Some(28),
                None,
            )],
            "Not enough disk space for 'unknown-model'. Free up space, then retry in Downloads.",
        ),
        (
            "unknown-model",
            vec![DownloadErrorLink::text("boom")],
            "Couldn't download 'unknown-model' (details in openwhisper.log). Retry in Downloads.",
        ),
    ];
    for (idx, (model, chain, expected)) in error_cases.iter().enumerate() {
        assert_eq!(
            describe_model_download_error(model, chain),
            *expected,
            "describe_model_download_error case #{idx} failed"
        );
    }

    // 4. format_download_size: all 5 cases from tools/parity/cases/services.hf_access.py
    assert_eq!(format_download_size("parakeet-v3"), "~714 MB");
    assert_eq!(format_download_size("orukeet-v0.1"), "~714 MB");
    assert_eq!(format_download_size("some/custom-repo"), "");
    assert_eq!(format_download_size("unknown-model"), "");
    assert_eq!(format_download_size(""), "");
}

#[test]
fn services_speech_endpoints_full_parity_golden_vectors() {
    use ow_core::{
        audio_destination_sentence, configured_endpoint, credential_owners, destination,
        endpoint_model, is_loopback_url, is_speech_model, list_models, normalize_base_url,
        save_model, save_selection, save_server, selected_endpoint, selected_model,
        valid_server_url, validate_api_key_env,
    };

    const BEFORE: &str = "2026-11-14";
    const AFTER: &str = "2027-02-26";

    let servers = json!({
        "api_transcription_servers": {
            "speaches": {
                "base_url": "http://gpu-box:8000/",
                "api_key_env": "SPEACHES_API_KEY",
                "model": " Systran/faster-whisper-large-v3 "
            },
            "vllm": {"base_url": "not a url", "api_key_env": "lower"},
            "localai": {
                "base_url": "http://127.0.0.1:8080/v1",
                "api_key_env": "LOCALAI_API_KEY",
                "model": "whisper-1"
            },
            "whisper_cpp": {"model": "   "},
            "custom": {"base_url": "https://speech.example.com/v1", "model": "tiny"},
            "groq": {"base_url": "http://127.0.0.1:1/v1", "model": "other"}
        }
    });

    // 1. valid_server_url & normalize_base_url (all 24 URLs from tools/parity/cases/services.speech_endpoints.py)
    let ok_urls = [
        ("http://gpu-box:8000/", "http://gpu-box:8000"),
        ("http://gpu-box:8000", "http://gpu-box:8000"),
        ("https://api.example.com/v1/", "https://api.example.com/v1"),
        ("  http://127.0.0.1:8000/v1  ", "http://127.0.0.1:8000/v1"),
        ("HTTP://Host:1/v1", "http://Host:1/v1"),
        ("http://[::1]:8000", "http://[::1]:8000"),
        ("http://h/a//", "http://h/a"),
        ("https://x.test/v1/audio/", "https://x.test/v1/audio"),
    ];
    for (raw, expected) in ok_urls {
        assert_eq!(
            normalize_base_url(raw).as_deref(),
            Ok(expected),
            "raw={raw:?}"
        );
        assert_eq!(
            valid_server_url(raw).as_deref(),
            Ok(expected),
            "raw={raw:?}"
        );
    }
    for bad in [
        "ftp://host/v1",
        "http://user:pw@host/v1",
        "http://user@host/v1",
        "http://:pw@host/v1",
        "http://@host/v1",
        "http://host/v1?key=1",
        "http://host/v1?",
        "http://host/v1#frag",
        "",
        "   ",
        "host:8000",
        "http://",
        "http:///v1",
        "http://[::1:8000",
        "http://h\t/v1",
        "http://h/v1;params",
    ] {
        assert!(
            normalize_base_url(bad).is_err(),
            "expected error for {bad:?}"
        );
    }

    // 2. validate_api_key_env (all 11 ENV_NAMES)
    assert_eq!(validate_api_key_env("").as_deref(), Ok(""));
    assert_eq!(validate_api_key_env("  ").as_deref(), Ok(""));
    assert_eq!(
        validate_api_key_env("OPENAI_API_KEY").as_deref(),
        Ok("OPENAI_API_KEY")
    );
    assert_eq!(
        validate_api_key_env(" GROQ_API_KEY ").as_deref(),
        Ok("GROQ_API_KEY")
    );
    assert_eq!(validate_api_key_env("_X").as_deref(), Ok("_X"));
    for bad_env in ["lower", "1ABC", "A-B", "A B", "ÄBC", "ABCé"] {
        assert!(
            validate_api_key_env(bad_env).is_err(),
            "expected invalid env {bad_env:?}"
        );
    }

    // 3. is_loopback_url (all 10 cases)
    let loopback_cases = [
        (None, false),
        (Some(""), false),
        (Some("http://127.0.0.1:8000/v1"), true),
        (Some("http://localhost/v1"), true),
        (Some("http://LOCALHOST/v1"), true),
        (Some("http://[::1]:9/v1"), true),
        (Some("http://127.0.0.2/v1"), false),
        (Some("https://api.groq.com/openai/v1"), false),
        (Some("http://user@localhost:8/v1"), true),
        (Some("localhost:8000"), false),
    ];
    for (url, expected) in loopback_cases {
        assert_eq!(is_loopback_url(url), expected, "loopback mismatch {url:?}");
    }

    // 4. configured_endpoint & selected_endpoint & timeout_s & self_hosted
    let ep_nonsense = configured_endpoint("nonsense", &json!({}));
    assert_eq!(ep_nonsense.id, "openai");
    assert!(ep_nonsense.is_openai());
    assert_eq!(ep_nonsense.timeout_s(), 120);

    // Non-configurable groq ignores saved overrides
    let ep_groq = configured_endpoint("groq", &servers);
    assert_eq!(
        ep_groq.base_url.as_deref(),
        Some("https://api.groq.com/openai/v1")
    );
    assert_eq!(ep_groq.timeout_s(), 120);
    assert!(!ep_groq.self_hosted());

    // Configured speaches uses gpu-box:8000 (not local, still self-hosted 600s)
    let ep_speaches = configured_endpoint("speaches", &servers);
    assert_eq!(ep_speaches.base_url.as_deref(), Some("http://gpu-box:8000"));
    assert_eq!(ep_speaches.api_key_env, "SPEACHES_API_KEY");
    assert!(!ep_speaches.is_local());
    assert!(ep_speaches.self_hosted());
    assert_eq!(ep_speaches.timeout_s(), 600);

    // Invalid vllm override falls back to preset default
    let ep_vllm = configured_endpoint("vllm", &servers);
    assert_eq!(
        ep_vllm.base_url.as_deref(),
        Some("http://127.0.0.1:8000/v1")
    );
    assert_eq!(ep_vllm.api_key_env, "");
    assert!(ep_vllm.is_local());
    assert_eq!(ep_vllm.timeout_s(), 600);

    // Unconfigured custom falls back to OpenAI in selected_endpoint
    let sel_custom_empty = selected_endpoint(&json!({"api_transcription_endpoint": "custom"}));
    assert_eq!(sel_custom_empty.id, "openai");

    // Configured remote custom is NOT self-hosted (timeout 120s)
    let mut custom_remote_settings = servers.clone();
    custom_remote_settings["api_transcription_endpoint"] = json!("custom");
    let sel_custom_remote = selected_endpoint(&custom_remote_settings);
    assert_eq!(sel_custom_remote.id, "custom");
    assert!(!sel_custom_remote.is_local());
    assert!(!sel_custom_remote.self_hosted());
    assert_eq!(sel_custom_remote.timeout_s(), 120);

    // Configured loopback custom IS self-hosted (timeout 600s)
    let ep_custom_local = configured_endpoint(
        "custom",
        &json!({"api_transcription_servers": {"custom": {"base_url": "http://127.0.0.1:9000/v1"}}}),
    );
    assert!(ep_custom_local.is_local());
    assert!(ep_custom_local.self_hosted());
    assert_eq!(ep_custom_local.timeout_s(), 600);

    // 5. endpoint_model, selected_model, list_models with OpenAI retirement dates
    let s_whisper = json!({"api_transcription_model": "whisper-1"});
    let ep_openai = configured_endpoint("openai", &s_whisper);
    assert_eq!(endpoint_model(&ep_openai, &s_whisper, BEFORE), "whisper-1");
    assert_eq!(
        endpoint_model(&ep_openai, &s_whisper, AFTER),
        "gpt-transcribe"
    );

    let s_legacy = json!({"selected_model": "api_gpt4o_mini"});
    assert_eq!(selected_model(&s_legacy, BEFORE), "gpt-4o-mini-transcribe");
    assert_eq!(selected_model(&s_legacy, AFTER), "gpt-transcribe");

    assert_eq!(
        endpoint_model(&ep_speaches, &servers, BEFORE),
        "Systran/faster-whisper-large-v3"
    );
    assert_eq!(
        endpoint_model(
            &configured_endpoint("whisper_cpp", &servers),
            &servers,
            BEFORE
        ),
        "whisper-1"
    );
    assert_eq!(list_models(&ep_openai, BEFORE).len(), 5);
    assert_eq!(
        list_models(&ep_openai, AFTER),
        vec!["gpt-transcribe".to_owned(), "gpt-6.3-astra".to_owned()]
    );
    assert_eq!(list_models(&ep_groq, AFTER).len(), 2);
    assert!(list_models(&configured_endpoint("whisper_cpp", &json!({})), BEFORE).is_empty());

    // 6. destination & audio_destination_sentence
    assert_eq!(destination(&ep_openai), "OpenAI");
    assert_eq!(
        audio_destination_sentence(&ep_openai),
        "Audio is uploaded to OpenAI."
    );
    assert_eq!(
        audio_destination_sentence(&configured_endpoint("localai", &servers)),
        "Audio stays on this computer: it goes to LocalAI (127.0.0.1:8080)."
    );
    assert_eq!(
        audio_destination_sentence(&ep_speaches),
        "Audio is uploaded to Speaches (gpu-box:8000)."
    );
    assert_eq!(
        audio_destination_sentence(&sel_custom_remote),
        "Audio is uploaded to speech.example.com."
    );

    // 7. credential_owners
    assert_eq!(
        credential_owners(&json!({})),
        vec![
            ("OPENAI_API_KEY".to_owned(), "OpenAI".to_owned()),
            ("GROQ_API_KEY".to_owned(), "Groq".to_owned()),
            ("ASSEMBLYAI_API_KEY".into(), "AssemblyAI".into()),
            ("COHERE_API_KEY".into(), "Cohere".into()),
            ("GEMINI_API_KEY".into(), "Google Gemini".into()),
        ]
    );
    assert_eq!(
        credential_owners(&servers),
        vec![
            ("OPENAI_API_KEY".to_owned(), "OpenAI".to_owned()),
            ("GROQ_API_KEY".to_owned(), "Groq".to_owned()),
            ("ASSEMBLYAI_API_KEY".into(), "AssemblyAI".into()),
            ("COHERE_API_KEY".into(), "Cohere".into()),
            ("GEMINI_API_KEY".into(), "Google Gemini".into()),
            ("SPEACHES_API_KEY".to_owned(), "Speaches".to_owned()),
            ("LOCALAI_API_KEY".to_owned(), "LocalAI".to_owned()),
        ]
    );

    // 8. _is_speech_model (all 13 cases)
    let speech_model_cases = [
        (json!({}), true),
        (json!({"id": "a"}), true),
        (json!({"task": "automatic-speech-recognition"}), true),
        (json!({"task": "text-to-speech"}), false),
        (json!({"task": null}), true),
        (json!({"task": 5}), true),
        (json!({"capabilities": ["transcript"]}), true),
        (json!({"capabilities": ["chat", "completion"]}), false),
        (json!({"capabilities": []}), true),
        (json!({"capabilities": "transcript"}), true),
        (json!({"capabilities": null}), true),
        (
            json!({"task": "automatic-speech-recognition", "capabilities": ["chat"]}),
            true,
        ),
        (
            json!({"task": "text-to-speech", "capabilities": ["transcript"]}),
            false,
        ),
    ];
    for (item, expected) in speech_model_cases {
        assert_eq!(is_speech_model(&item), expected, "item={item}");
    }

    // 9. save_selection, save_model, save_server
    let mut s = json!({});
    save_selection(&mut s, "speaches").expect("save_selection speaches");
    assert_eq!(s["api_transcription_endpoint"], "speaches");
    assert!(save_selection(&mut s, "nonsense").is_err());
    assert!(save_selection(&mut s, "").is_err());

    let mut sm = json!({});
    save_model(&mut sm, "openai", " gpt-transcribe ").expect("save_model openai");
    assert_eq!(sm["api_transcription_model"], "gpt-transcribe");
    assert!(save_model(&mut sm, "openai", "whisper-large-v3").is_err());
    assert!(save_model(&mut sm, "openai", "   ").is_err());
    assert!(save_model(&mut sm, "groq", "x").is_err());
    assert!(save_model(&mut sm, "nonsense", "x").is_err());

    let mut sm_junk = json!({"api_transcription_servers": "junk"});
    save_model(&mut sm_junk, "custom", "m").expect("overwrite junk servers");
    assert_eq!(sm_junk["api_transcription_servers"]["custom"]["model"], "m");

    let mut ss = servers.clone();
    save_server(&mut ss, "speaches", "http://gpu-box:8000/", "", "m")
        .expect("save_server clear key");
    assert_eq!(
        ss["api_transcription_servers"]["speaches"]["base_url"],
        "http://gpu-box:8000"
    );
    assert!(
        ss["api_transcription_servers"]["speaches"]
            .get("api_key_env")
            .is_none()
    );
    assert_eq!(ss["api_transcription_servers"]["speaches"]["model"], "m");
    assert!(save_server(&mut ss, "groq", "http://127.0.0.1:1/v1", "", "m").is_err());
    assert!(save_server(&mut ss, "openai", "http://127.0.0.1:1/v1", "", "m").is_err());
    assert!(save_server(&mut ss, "custom", "ftp://host/v1", "", "m").is_err());
    assert!(save_server(&mut ss, "custom", "http://user:pw@host/v1", "", "m").is_err());
    assert!(save_server(&mut ss, "custom", "http://host/v1", "lower", "m").is_err());
    assert!(save_server(&mut ss, "custom", "http://host/v1", "", "").is_err());
    let mut sv = json!({});
    save_server(&mut sv, "vllm", " http://h:1 ", " KEY ", " model ").expect("trimmed vllm");
    assert_eq!(
        sv["api_transcription_servers"]["vllm"]["base_url"],
        "http://h:1"
    );
    assert_eq!(
        sv["api_transcription_servers"]["vllm"]["api_key_env"],
        "KEY"
    );
    assert_eq!(sv["api_transcription_servers"]["vllm"]["model"], "model");
}
