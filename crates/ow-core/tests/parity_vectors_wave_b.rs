//! Wave B golden-vector parity tests for `ow-core`.
//!
//! Replays deterministic cases covering:
//! - `tools/parity/cases/services.speech_endpoints.py` (built-in cloud & self-hosted endpoints,
//!   protocols, API key env names, and settings round-trip)
//! - `tools/parity/cases/services.hf_access.py` (`HfAccessPolicy` settings contract & pinned HF URLs)
//! - `tools/parity/cases/services.batch_upload.py` (`BatchRelation` settings & serialization contract)
//! - `tools/parity/cases/services.models.py` & `services.gpu_info.py` (`TranscriptionRecord::preview_text`
//!   full golden vectors, speech/whisper model catalog, backend selection, and `NvidiaGpuInfo` CUDA compatibility)

use ow_core::catalog::{
    self, CLOUD_SPEECH_ENDPOINTS, COMPONENT_CATALOG, CUDA_MIN_COMPUTE_CAPABILITY, SPEECH_MODELS,
    WHISPER_MODELS,
};
use ow_core::{
    AppSettings, BatchRelation, EntryKind, HfAccessPolicy, HostCapabilities, MeetingAsrSource,
    NvidiaGpuInfo, PlatformTag, TranscriptionRecord,
};

fn record_with_text(text: &str) -> TranscriptionRecord {
    TranscriptionRecord {
        id: "rec_preview".to_owned(),
        text: text.to_owned(),
        raw_text: None,
        cleaned_text: None,
        timestamp: "2026-10-21T14:32:05Z".to_owned(),
        model: "parakeet-v3".to_owned(),
        audio_file: None,
        transcription_time: None,
        audio_duration: None,
        file_size: None,
        cleanup_provider: None,
        cleanup_model: None,
        cleanup_level: None,
        source_name: None,
        title: None,
        entry_kind: Some(EntryKind::Dictation),
        language: None,
        app_id: None,
        app_name: None,
        app_category: None,
        ref_prefix: None,
        record_number: None,
        origin_device_id: None,
        origin_device_name: None,
    }
}

#[test]
fn speech_endpoints_catalog_and_settings_parity() {
    let expected_ids = [
        ("openai", true, "OPENAI_API_KEY", "openai", "gpt-transcribe"),
        (
            "groq",
            true,
            "GROQ_API_KEY",
            "openai",
            "whisper-large-v3-turbo",
        ),
        (
            "assemblyai",
            true,
            "ASSEMBLYAI_API_KEY",
            "assemblyai_dictation",
            "cleaned",
        ),
        (
            "cohere",
            true,
            "COHERE_API_KEY",
            "cohere",
            "cohere-transcribe-2.0",
        ),
        (
            "gemini",
            true,
            "GEMINI_API_KEY",
            "gemini",
            "gemini-transcribe-1",
        ),
        (
            "speaches",
            false,
            "",
            "openai",
            "Systran/faster-whisper-small",
        ),
        ("localai", false, "", "openai", "whisper-1"),
        ("vllm", false, "", "openai", "openai/whisper-large-v3-turbo"),
        ("whisper_cpp", false, "", "openai", "whisper-1"),
        ("custom", false, "", "openai", "whisper-1"),
    ];

    assert_eq!(CLOUD_SPEECH_ENDPOINTS.len(), expected_ids.len());
    for (id, hosted, key_env, protocol, default_model) in expected_ids {
        let ep =
            catalog::find_cloud_endpoint(id).unwrap_or_else(|| panic!("missing endpoint {id}"));
        assert_eq!(ep.hosted, hosted, "hosted mismatch for {id}");
        assert_eq!(ep.api_key_env, key_env, "api_key_env mismatch for {id}");
        assert_eq!(ep.protocol, protocol, "protocol mismatch for {id}");
        assert_eq!(
            ep.default_model, default_model,
            "default_model mismatch for {id}"
        );
        if id == "custom" {
            assert!(ep.base_url.is_none());
        } else {
            assert!(ep.base_url.is_some(), "expected base_url for {id}");
        }
        if hosted {
            assert!(
                ep.known_models.contains(&default_model),
                "hosted endpoint {id} default_model must be in known_models"
            );
        }
    }

    assert!(catalog::find_cloud_endpoint("nonsense").is_none());

    let openai = catalog::find_cloud_endpoint("openai").expect("openai endpoint");
    for model in [
        "gpt-transcribe",
        "gpt-4o-transcribe",
        "gpt-4o-mini-transcribe",
        "whisper-1",
    ] {
        assert!(openai.known_models.contains(&model));
    }

    // Settings JSON containing `api_transcription_servers` preserves unknown/custom server configs
    // losslessly through `AppSettings` round-trip (`services.speech_endpoints.py` `SERVERS`).
    let raw = r#"{
        "api_transcription_endpoint": "speaches",
        "api_transcription_model": "gpt-4o-transcribe",
        "api_transcription_servers": {
            "speaches": {
                "base_url": "http://gpu-box:8000/",
                "api_key_env": "SPEACHES_API_KEY",
                "model": " Systran/faster-whisper-large-v3 "
            },
            "custom": {
                "base_url": "https://speech.example.com/v1",
                "model": "tiny"
            }
        }
    }"#;
    let parsed = AppSettings::from_json_str(raw).expect("parse speech_endpoints settings");
    assert_eq!(parsed.speech.api_transcription_endpoint, "speaches");
    assert_eq!(parsed.speech.api_transcription_model, "gpt-4o-transcribe");
    let servers = parsed
        .speech
        .api_transcription_servers
        .as_ref()
        .expect("api_transcription_servers");
    assert!(servers.contains_key("speaches"));
    assert!(servers.contains_key("custom"));
    let round_tripped =
        AppSettings::from_json_str(&parsed.to_json_string_pretty().expect("serialize"))
            .expect("reparse");
    assert_eq!(parsed, round_tripped);
}

#[test]
fn hf_access_policy_and_pinned_hf_artifacts_parity() {
    let defaults = AppSettings::default();
    assert_eq!(defaults.speech.hf_access_policy, HfAccessPolicy::Ask);

    for (wire, expected) in [
        ("ask", HfAccessPolicy::Ask),
        ("always", HfAccessPolicy::Always),
        ("never", HfAccessPolicy::Never),
    ] {
        let json_doc = format!(r#"{{"hf_access_policy": "{wire}"}}"#);
        let s = AppSettings::from_json_str(&json_doc).expect("parse hf_access_policy");
        assert_eq!(s.speech.hf_access_policy, expected);
        let dumped = serde_json::to_string(&expected).expect("serialize policy");
        assert_eq!(dumped, format!("\"{wire}\""));
    }

    assert!(!SPEECH_MODELS.is_empty());
    let mut pinned_count = 0usize;
    for model in SPEECH_MODELS {
        for art in model.artifacts {
            pinned_count += 1;
            assert!(
                art.url.starts_with("https://huggingface.co/"),
                "unexpected model URL {}",
                art.url
            );
            assert!(
                art.url.contains("/resolve/"),
                "HF URL should resolve pinned commit: {}",
                art.url
            );
            assert!(
                !art.url.contains("/resolve/main/"),
                "HF URL must pin a commit SHA, not floating main: {}",
                art.url
            );
            assert_eq!(art.sha256.len(), 64, "invalid sha256 on {}", art.name);
            assert!(art.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
            assert!(art.size_bytes > 0, "zero size on {}", art.name);
        }
    }
    assert!(pinned_count >= 3, "expected pinned HF speech artifacts");
}

#[test]
fn batch_relation_and_models_preview_text_golden_vectors_parity() {
    // `services.batch_upload.py` pins the three storable relations: separate, sequential, custom.
    for (wire, expected) in [
        ("separate", BatchRelation::Separate),
        ("sequential", BatchRelation::Sequential),
        ("custom", BatchRelation::Custom),
    ] {
        let json_doc = format!(r#"{{"transcript_batch_relation": "{wire}"}}"#);
        let parsed = AppSettings::from_json_str(&json_doc).expect("parse batch relation");
        assert_eq!(parsed.ai.transcript_batch_relation, expected);
        assert_eq!(
            serde_json::to_string(&expected).expect("ser"),
            format!("\"{wire}\"")
        );
    }

    // Exact `TranscriptionHistory.preview_text` golden vectors from `tools/parity/cases/services.models.py`:
    // cuts in Unicode code points (not UTF-8 bytes), at the last ASCII space (U+0020) in the first 100.
    assert_eq!(record_with_text("").preview_text(), "Empty transcript");
    assert_eq!(record_with_text("   ").preview_text(), "Empty transcript");
    assert_eq!(record_with_text("\n\t ").preview_text(), "Empty transcript");
    assert_eq!(record_with_text("short").preview_text(), "short");
    assert_eq!(record_with_text("  padded  ").preview_text(), "padded");
    assert_eq!(
        record_with_text(&"x".repeat(100)).preview_text(),
        "x".repeat(100)
    );
    assert_eq!(
        record_with_text(&"x".repeat(101)).preview_text(),
        format!("{}...", "x".repeat(100))
    );
    assert_eq!(
        record_with_text(&format!("{} yz", "x".repeat(99))).preview_text(),
        format!("{}...", "x".repeat(99))
    );
    assert_eq!(
        record_with_text(&format!("{} yz", "x".repeat(100))).preview_text(),
        format!("{}...", "x".repeat(100))
    );
    assert_eq!(
        record_with_text(&format!("{} y z", "x".repeat(98))).preview_text(),
        format!("{}...", "x".repeat(98))
    );
    // Multi-byte UTF-8 and astral emoji cut strictly by code points.
    assert_eq!(
        record_with_text(&"é".repeat(101)).preview_text(),
        format!("{}...", "é".repeat(100))
    );
    let emoji = format!("{} {}", "\u{1F600}".repeat(60), "\u{1F600}".repeat(60));
    assert_eq!(
        record_with_text(&emoji).preview_text(),
        format!("{}...", "\u{1F600}".repeat(60))
    );
    let cjk = "我喜欢你".repeat(30); // 120 chars, no spaces
    assert_eq!(
        record_with_text(&cjk).preview_text(),
        format!("{}...", cjk.chars().take(100).collect::<String>())
    );
    // NBSP (U+00A0) is NOT U+0020 space, so does not split before 100.
    let nbsp = "a\u{00a0}".repeat(60);
    assert_eq!(
        record_with_text(&nbsp).preview_text(),
        format!("{}...", nbsp.chars().take(100).collect::<String>())
    );

    // Speech & Whisper model catalog lookups and backend family isolation.
    assert_eq!(
        catalog::default_model_for_backend("parakeet").expect("parakeet default"),
        "parakeet-v3"
    );
    assert_eq!(
        catalog::default_model_for_backend("parakeet_unified").expect("unified default"),
        "parakeet-unified-en"
    );
    assert!(catalog::default_model_for_backend("unknown_backend").is_err());

    assert_eq!(catalog::backend_of_model("parakeet-v3"), "parakeet");
    assert_eq!(catalog::backend_of_model("orukeet-v0.1"), "parakeet");
    assert_eq!(
        catalog::backend_of_model("parakeet-unified-en"),
        "parakeet_unified"
    );
    assert_eq!(catalog::backend_of_model("large-v3-turbo"), "local_whisper");

    let mut settings = AppSettings::default();
    settings
        .speech
        .local_asr_models
        .insert("parakeet".to_owned(), "parakeet-unified-en".to_owned());
    assert_eq!(
        catalog::selected_model_for_backend(&settings, "parakeet").expect("selected"),
        "parakeet-v3"
    );
    settings
        .speech
        .local_asr_models
        .insert("parakeet".to_owned(), "orukeet-v0.1".to_owned());
    assert_eq!(
        catalog::selected_model_for_backend(&settings, "parakeet").expect("selected"),
        "orukeet-v0.1"
    );

    assert!(!WHISPER_MODELS.is_empty());
    assert!(catalog::find_whisper_model("tiny").is_some());
    assert!(catalog::find_whisper_model("no-such-whisper").is_none());

    // `TranscriptionRecord` formatted_ref suppresses local numbers on remote copies (`a17`).
    let mut rec = record_with_text("Hello from OpenWhisper");
    rec.ref_prefix = Some("R".to_owned());
    rec.record_number = Some(7);
    assert_eq!(rec.formatted_ref(), "R-007");
    rec.origin_device_id = Some("dev_remote".to_owned());
    assert_eq!(rec.formatted_ref(), "");
}

#[test]
fn nvidia_gpu_capabilities_and_meeting_speech_privacy_parity() {
    assert_eq!(CUDA_MIN_COMPUTE_CAPABILITY, (7, 5));

    let pre_turing_linux = HostCapabilities {
        platform: Some(PlatformTag::LinuxX86_64),
        nvidia_gpu: Some(NvidiaGpuInfo {
            name: "NVIDIA GeForce GTX 1050 Ti".to_owned(),
            compute_capability: Some((6, 1)),
        }),
        ..HostCapabilities::default()
    };
    let turing = HostCapabilities {
        platform: Some(PlatformTag::WinAmd64),
        nvidia_gpu: Some(NvidiaGpuInfo {
            name: "NVIDIA GeForce RTX 2060".to_owned(),
            compute_capability: Some((7, 5)),
        }),
        ..HostCapabilities::default()
    };
    let ampere = HostCapabilities {
        platform: Some(PlatformTag::LinuxX86_64),
        nvidia_gpu: Some(NvidiaGpuInfo {
            name: "NVIDIA RTX A4000".to_owned(),
            compute_capability: Some((8, 6)),
        }),
        ..HostCapabilities::default()
    };

    let nemo_cuda_win = catalog::find_component_entry(
        catalog::component_id::ASR_NVIDIA_CUDA,
        PlatformTag::WinAmd64,
    )
    .expect("asr-nvidia-cuda win");
    let nemo_cuda_linux = catalog::find_component_entry(
        catalog::component_id::ASR_NVIDIA_CUDA,
        PlatformTag::LinuxX86_64,
    )
    .expect("asr-nvidia-cuda linux");

    // Cross-platform compatibility check rejects Windows artifact on Linux and vice versa.
    assert!(catalog::check_component_compatibility(nemo_cuda_win, &ampere).is_err());
    assert!(catalog::check_component_compatibility(nemo_cuda_win, &turing).is_ok());
    assert!(catalog::check_component_compatibility(nemo_cuda_linux, &ampere).is_ok());

    // Pre-Turing (CC 6.1 < 7.5) on Linux selects Vulkan runtime; Turing+ selects CUDA.
    assert_eq!(
        catalog::nvidia_gpu_runtime(&pre_turing_linux),
        catalog::component_id::ASR_NVIDIA_VULKAN
    );
    assert_eq!(
        catalog::nvidia_gpu_runtime(&turing),
        catalog::component_id::ASR_NVIDIA_CUDA
    );
    assert_eq!(
        catalog::nvidia_gpu_runtime(&ampere),
        catalog::component_id::ASR_NVIDIA_CUDA
    );
    assert_eq!(catalog::auto_device("parakeet", &turing), "cuda");
    assert!(
        catalog::available_component_ids(&pre_turing_linux)
            .contains(&catalog::component_id::ASR_NVIDIA_VULKAN)
    );
    assert!(
        catalog::available_component_ids(&turing).contains(&catalog::component_id::ASR_NVIDIA_CUDA)
    );
    assert!(COMPONENT_CATALOG.iter().any(|c| {
        c.component_id == catalog::component_id::ONNXRUNTIME_CPU
            && c.platform == PlatformTag::WinAmd64
    }));

    // Meeting speech resolution never silently sends meeting audio to a remote dictation host
    // (`a10-meeting-speech-stays-local`).
    let mut settings = AppSettings::default();
    let mut client_cfg = std::collections::BTreeMap::new();
    client_cfg.insert("host".to_owned(), serde_json::json!("studio.local"));
    settings.remote.remote_engine_client = Some(client_cfg);
    settings.meetings.meeting_asr_source = MeetingAsrSource::Local;
    let resolved = catalog::resolve_meeting_speech(&settings);
    assert_eq!(resolved.source, MeetingAsrSource::Local);
}
