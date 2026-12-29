//! Parity golden-vector tests for `ow-core`.
//!
//! Mirrors upstream cases in `tools/parity/cases/services.settings.py`,
//! `tools/parity/cases/services.ui_instance.py`, and `docs/port/differences.md`
//! (`a01-no-checkout-data-root`, `a01-single-instance-every-platform`,
//! `a10-meeting-speech-stays-local`, `a10-openai-speakers-read-local`,
//! `a14-auto-device-fallback`, `a14-runtime-folder-checked`, amendment 16).

use std::path::{Path, PathBuf};

use ow_core::catalog::{
    self, COMPONENT_CATALOG, EngineMissing, HostCapabilities, NvidiaGpuInfo, PlatformTag,
    SPEECH_MODELS, SpeechBackendKind, component_id,
};
use ow_core::identity::{
    AppIdentity, AppPaths, BackupKind, MapEnv, TargetOs, normalize_data_root_for_key, sha256_hex,
    single_instance_key, single_instance_name,
};
use ow_core::settings::{
    AppSettings, CleanupLevel, LEGACY_STREAMING_KEYS, MeetingAsrSource, MeetingSpeakerIdBackend,
    RecordingOverlayLook, RecordingTriggerMode, UiTheme, default_hotkeys,
};
use serde_json::json;

#[test]
fn settings_defaults_match_openwhisper_schema() {
    let settings = AppSettings::from_json_str("{}").expect("empty object parses to defaults");
    settings.validate().expect("default settings validate");

    assert_eq!(settings.speech.selected_model, "parakeet");
    assert_eq!(settings.speech.api_transcription_model, "gpt-transcribe");
    assert_eq!(settings.speech.api_transcription_endpoint, "openai");
    assert_eq!(settings.appearance.ui_theme, UiTheme::Dark);
    assert_eq!(settings.appearance.ui_font_scale, 100);
    assert_eq!(
        settings.appearance.recording_overlay_look,
        RecordingOverlayLook::Bars
    );
    assert_eq!(
        settings.audio.recording_trigger_mode,
        RecordingTriggerMode::Toggle
    );
    assert!(settings.audio.recording_hands_free_latch);
    assert_eq!(settings.audio.max_saved_recordings, 20);
    assert_eq!(settings.audio.max_saved_recordings_mb, 1024);
    assert!(settings.paste.auto_paste);
    assert!(settings.paste.copy_clipboard);
    assert!(!settings.paste.restore_clipboard);
    assert!(settings.general.minimize_tray);
    assert_eq!(settings.ai.transcript_cleanup_level, CleanupLevel::Medium);
    assert_eq!(settings.automation.mcp_port, 8767);
    assert_eq!(settings.remote.remote_host_port, 47821);
    assert_eq!(
        settings.meetings.meeting_speaker_id_backend,
        MeetingSpeakerIdBackend::Local
    );

    let win_hotkeys = default_hotkeys(TargetOs::Windows);
    assert_eq!(
        win_hotkeys.get("record_toggle").map(String::as_str),
        Some("kp *")
    );
    assert_eq!(win_hotkeys.get("cancel").map(String::as_str), Some("kp -"));
    assert_eq!(
        win_hotkeys.get("enable_disable").map(String::as_str),
        Some("ctrl+alt+kp *")
    );
    assert_eq!(
        win_hotkeys.get("minimize_tray").map(String::as_str),
        Some("ctrl+alt+m")
    );
    assert_eq!(
        win_hotkeys.get("paste_walkthrough").map(String::as_str),
        Some("ctrl+shift+f12")
    );

    let mac_hotkeys = default_hotkeys(TargetOs::MacOs);
    assert_eq!(
        mac_hotkeys.get("record_toggle").map(String::as_str),
        Some("ctrl+alt+r")
    );
    assert_eq!(
        mac_hotkeys.get("cancel").map(String::as_str),
        Some("ctrl+alt+escape")
    );
    assert_eq!(
        mac_hotkeys.get("enable_disable").map(String::as_str),
        Some("ctrl+alt+shift+r")
    );
}

#[test]
fn settings_legacy_migrations_and_unknown_field_preservation() {
    // Legacy pre-2.0 API model aliases -> "api"
    for legacy_model in ["api_whisper", "api_gpt4o", "api_gpt4o_mini"] {
        let raw = json!({
            "selected_model": legacy_model,
            "meeting_agent_core": "direct",
            "ui_font_scale": 101,
            "streaming_overlay_font_size": 99,
            "max_saved_recordings": 0,
            "max_saved_recordings_mb": 0,
            "walkthrough_capture_delay": 4,
            "meeting_language": "  EN  ",
            "meeting_speaker_id_backend": "openai",
            "recording_overlay_look": "orb",
            "whisper_model": "large-v3",
            "whisper_compute_type": "float16",
            "future_unknown_nested": { "alpha": [1, 2, 3], "beta": true }
        })
        .to_string();

        let mut settings = AppSettings::from_json_str(&raw).expect("parse legacy settings");
        settings.validate().expect("migrated settings validate");

        assert_eq!(settings.speech.selected_model, "api");
        assert_eq!(settings.meetings.meeting_agent_core, "pi");
        assert_eq!(settings.appearance.ui_font_scale, 100);
        assert_eq!(settings.appearance.streaming_overlay_font_size, 48);
        assert_eq!(settings.audio.max_saved_recordings, 1);
        assert_eq!(settings.audio.max_saved_recordings_mb, 1);
        assert_eq!(settings.walkthroughs.walkthrough_capture_delay, 0);
        assert_eq!(settings.meetings.meeting_language, "en");
        // a10-openai-speakers-read-local: stored openai reads as Local
        assert_eq!(
            settings.effective_meeting_speaker_id_backend(),
            MeetingSpeakerIdBackend::Local
        );
        // Overlay look alias "orb" -> Pulse
        assert_eq!(
            settings.appearance.recording_overlay_look,
            RecordingOverlayLook::Pulse
        );
        // Unknown & dropped-engine fields preserved verbatim
        assert_eq!(
            settings.extra.get("whisper_model"),
            Some(&json!("large-v3"))
        );
        assert_eq!(
            settings.extra.get("future_unknown_nested"),
            Some(&json!({ "alpha": [1, 2, 3], "beta": true }))
        );

        let round_trip =
            AppSettings::from_json_str(&settings.to_json_string_pretty().expect("serialize"))
                .expect("reparse");
        assert_eq!(round_trip, settings);

        // Dropping legacy streaming keys removes only those exact keys
        for &legacy_key in LEGACY_STREAMING_KEYS {
            settings.extra.insert(legacy_key.to_owned(), json!(true));
        }
        let dropped = settings.drop_legacy_streaming_keys();
        assert_eq!(dropped, LEGACY_STREAMING_KEYS.len());
        assert!(settings.extra.contains_key("whisper_model"));
    }
}

#[test]
fn sanitize_for_restore_clears_network_automation_pairings_and_consents() {
    let raw = json!({
        "mcp_enabled": true,
        "mcp_tailscale_enabled": true,
        "mcp_events_enabled": true,
        "api_run_actions": true,
        "api_control_recording": true,
        "api_text_filters": true,
        "api_agent_prompts": true,
        "remote_host_enabled": true,
        "remote_host_devices": [{ "id": "dev-1", "name": "Laptop" }],
        "remote_engine_client": { "host": "192.168.1.5", "port": 47821 },
        "remote_host_manage_mcp": true,
        "remote_client_history": true,
        "meeting_context_folder_enabled": true,
        "meeting_context_folder_path": "C:\\Users\\Alice\\Vault",
        "meeting_remote_fingerprint": "aa:bb:cc",
        "meeting_cloud_consent_given": true,
        "meeting_audio_upload_consent_given": true,
        "ui_theme": "light",
        "auto_paste": false
    })
    .to_string();

    let mut settings = AppSettings::from_json_str(&raw).expect("parse");
    settings.sanitize_for_restore();

    assert!(!settings.automation.mcp_enabled);
    assert!(!settings.automation.mcp_tailscale_enabled);
    assert!(!settings.automation.mcp_events_enabled);
    assert!(!settings.automation.api_run_actions);
    assert!(!settings.automation.api_control_recording);
    assert!(!settings.automation.api_text_filters);
    assert!(!settings.automation.api_agent_prompts);
    assert!(!settings.remote.remote_host_enabled);
    assert!(settings.remote.remote_host_devices.is_empty());
    assert!(settings.remote.remote_engine_client.is_none());
    assert!(!settings.remote.remote_host_manage_mcp);
    assert!(!settings.remote.remote_client_history);
    assert!(!settings.meetings.meeting_context_folder_enabled);
    assert!(settings.meetings.meeting_context_folder_path.is_empty());
    assert!(settings.meetings.meeting_remote_fingerprint.is_empty());
    assert!(!settings.privacy.meeting_cloud_consent_given);
    assert!(!settings.privacy.meeting_audio_upload_consent_given);

    // Safe user preferences survive restore
    assert_eq!(settings.appearance.ui_theme, UiTheme::Light);
    assert!(!settings.paste.auto_paste);
}

#[test]
fn catalog_and_cpu_fallback_rules_match_differences_contract() {
    // Built-in catalog exposes Parakeet TDT v3 & Orukeet with pinned SHA-256 artifacts
    assert!(SPEECH_MODELS.iter().any(|m| m.key == "parakeet-v3"));
    assert!(SPEECH_MODELS.iter().any(|m| m.key == "orukeet-v0.1"));
    assert_eq!(
        SpeechBackendKind::from_id("api_whisper"),
        Some(SpeechBackendKind::Api)
    );
    assert_eq!(
        SpeechBackendKind::from_id("parakeet"),
        Some(SpeechBackendKind::Parakeet)
    );
    assert!(COMPONENT_CATALOG.iter().any(|c| {
        c.component_id == component_id::ASR_NVIDIA_CPU
            && c.platform == PlatformTag::WinAmd64
            && c.is_published()
    }));

    // a14-auto-device-fallback: Auto falls back to CPU when CUDA runtime is absent
    let mut host_with_gpu_cpu_only = HostCapabilities {
        platform: Some(PlatformTag::WinAmd64),
        nvidia_gpu: Some(NvidiaGpuInfo {
            name: "RTX 4070".to_owned(),
            compute_capability: Some((8, 9)),
        }),
        ..HostCapabilities::default()
    };
    host_with_gpu_cpu_only
        .installed_components
        .insert(component_id::ASR_NVIDIA_CPU.to_owned());

    let auto_rt = catalog::resolve_runtime("parakeet", "auto", &host_with_gpu_cpu_only)
        .expect("resolve auto");
    assert_eq!(auto_rt.device, "cpu");
    assert_eq!(auto_rt.component_id, component_id::ASR_NVIDIA_CPU);
    assert!(auto_rt.fell_back_to_cpu);

    // Explicit cuda NEVER silently falls back to CPU
    let explicit_cuda = catalog::resolve_runtime("parakeet", "cuda", &host_with_gpu_cpu_only)
        .expect("resolve explicit cuda");
    assert_eq!(explicit_cuda.device, "cuda");
    assert_eq!(explicit_cuda.component_id, component_id::ASR_NVIDIA_CUDA);
    assert!(!explicit_cuda.fell_back_to_cpu);

    // Linux pre-Turing GPU selects Vulkan over CUDA
    let linux_pascal = HostCapabilities {
        platform: Some(PlatformTag::LinuxX86_64),
        nvidia_gpu: Some(NvidiaGpuInfo {
            name: "GTX 1080".to_owned(),
            compute_capability: Some((6, 1)),
        }),
        ..HostCapabilities::default()
    };
    assert_eq!(
        catalog::nvidia_gpu_runtime(&linux_pascal),
        component_id::ASR_NVIDIA_VULKAN
    );

    // a14-runtime-folder-checked: custom runtime_dir without library vs CPU-only build
    let mut settings_custom = AppSettings::default();
    settings_custom.speech.runtime_dir = r"D:\custom-nemo".to_owned();
    let host_missing_lib = HostCapabilities {
        platform: Some(PlatformTag::WinAmd64),
        custom_runtime_dir_has_library: Some(false),
        custom_runtime_dir_has_gpu: Some(false),
        ..HostCapabilities::default()
    };
    let missing_engine =
        catalog::resolve_local_engine(&settings_custom, &host_missing_lib, true).expect("resolve");
    assert_eq!(missing_engine.missing_state, EngineMissing::RuntimeMissing);
    assert!(
        missing_engine
            .missing_message
            .as_deref()
            .unwrap_or("")
            .contains("No speech runtime in D:\\custom-nemo")
    );

    settings_custom
        .speech
        .local_asr_devices
        .insert("parakeet".to_owned(), "cuda".to_owned());
    let host_cpu_build = HostCapabilities {
        platform: Some(PlatformTag::WinAmd64),
        custom_runtime_dir_has_library: Some(true),
        custom_runtime_dir_has_gpu: Some(false),
        ..HostCapabilities::default()
    };
    let refused_gpu =
        catalog::resolve_local_engine(&settings_custom, &host_cpu_build, true).expect("resolve");
    assert_eq!(refused_gpu.missing_state, EngineMissing::RuntimeMissing);
    assert!(
        refused_gpu
            .missing_message
            .as_deref()
            .unwrap_or("")
            .contains("holds a CPU build of NeMo-Speech.cpp")
    );

    // a10-meeting-speech-stays-local: remote dictation NEVER routes meeting speech to paired host
    let mut remote_dictation = AppSettings::default();
    remote_dictation.speech.selected_model = "remote".to_owned();
    let meeting_speech = catalog::resolve_meeting_speech(&remote_dictation);
    assert_eq!(meeting_speech.source, MeetingAsrSource::Local);

    // Only explicit separate remote meeting route with confirmed fingerprint resolves Remote
    remote_dictation.meetings.meeting_speech_separate = true;
    remote_dictation.meetings.meeting_asr_source = MeetingAsrSource::Remote;
    remote_dictation.meetings.meeting_remote_fingerprint = "SHA256:confirmed-host".to_owned();
    let confirmed_remote = catalog::resolve_meeting_speech(&remote_dictation);
    assert_eq!(confirmed_remote.source, MeetingAsrSource::Remote);
    assert_eq!(
        confirmed_remote.remote_host_fingerprint.as_deref(),
        Some("SHA256:confirmed-host")
    );
}

#[test]
fn single_instance_key_hashing_and_identity_paths() {
    // Golden vectors from tools/parity/cases/services.ui_instance.py
    let win_variants = [
        Path::new(r"C:\Data"),
        Path::new("c:/data/"),
        Path::new(r"C:\Data\"),
        Path::new(r"C:\DATA"),
    ];
    let first_key = single_instance_key(win_variants[0], TargetOs::Windows);
    assert_eq!(first_key.len(), 16);
    assert!(
        first_key
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
    for path in &win_variants[1..] {
        assert_eq!(
            single_instance_key(path, TargetOs::Windows),
            first_key,
            "Windows normalization mismatch for {path:?}"
        );
    }
    assert_eq!(
        normalize_data_root_for_key(Path::new("c:/data/"), TargetOs::Windows),
        r"c:\data"
    );
    assert_eq!(first_key, &sha256_hex(br"c:\data")[..16]);

    // a01-single-instance-every-platform: Windows hashes lowercase account to 8 hex digits; POSIX uses UID
    let win_a = single_instance_name(
        AppIdentity::openwhisper(),
        "Alice",
        Path::new(r"C:\Data"),
        TargetOs::Windows,
    );
    let win_a_lower = single_instance_name(
        AppIdentity::openwhisper(),
        "alice",
        Path::new(r"C:\Data"),
        TargetOs::Windows,
    );
    let win_b = single_instance_name(
        AppIdentity::openwhisper(),
        "Bob",
        Path::new(r"C:\Data"),
        TargetOs::Windows,
    );
    assert_eq!(win_a, win_a_lower);
    assert_ne!(win_a, win_b);
    assert!(win_a.starts_with("openwhisper-ui-"));
    assert_eq!(
        win_a,
        format!(
            "openwhisper-ui-{}-{}",
            &sha256_hex(b"alice")[..8],
            first_key
        )
    );

    let linux_name = single_instance_name(
        AppIdentity::openwhisper(),
        "1000",
        Path::new("/home/alice/.local/share/OpenWhisper"),
        TargetOs::Linux,
    );
    assert!(linux_name.starts_with("openwhisper-ui-1000-"));

    // Identity paths and backup format recognition (a01-no-checkout-data-root, a10-fvbackup-format)
    let id = AppIdentity::openwhisper();
    assert_eq!(id.product, "OpenWhisper");
    assert_eq!(id.settings_file, "openwhisper_settings.json");
    assert_eq!(id.database_file, "openwhisper.db");
    assert_eq!(id.backup_extension, ".owbackup");
    assert_eq!(id.backup_format, "openwhisper-backup");

    assert_eq!(
        BackupKind::from_path(Path::new("snap.owbackup")),
        Some(BackupKind::OpenWhisper)
    );
    assert_eq!(
        BackupKind::from_path(Path::new("snap.FVBACKUP")),
        Some(BackupKind::FioriVoceLegacy)
    );
    assert_eq!(
        BackupKind::FioriVoceLegacy.settings_member(),
        "data/fiorivoce_settings.json"
    );

    let env = MapEnv::new()
        .with_var("LOCALAPPDATA", r"C:\Users\Pat\AppData\Local")
        .with_var("USERPROFILE", r"C:\Users\Pat")
        .with_var("OPENWHISPER_DATA_DIR", r"~\MyOpenWhisper");
    let paths = AppPaths::resolve(id, &env, TargetOs::Windows);
    assert_eq!(
        paths.data_dir,
        PathBuf::from(r"C:\Users\Pat").join("MyOpenWhisper")
    );
    assert_eq!(paths.env_file(), paths.data_dir.join(".env"));
    assert_eq!(
        paths.models_dir,
        PathBuf::from(r"C:\Users\Pat\AppData\Local")
            .join("OpenWhisper")
            .join("speech-models")
    );
    assert_eq!(
        paths.runtimes_dir,
        PathBuf::from(r"C:\Users\Pat\AppData\Local")
            .join("OpenWhisper")
            .join("components")
    );
}
