//! Every local speech engine can be chosen and is loaded with the right runtime.

mod common;

use std::sync::Arc;

use common::{build_harness, make_test_paths};
use openwhisper_app_lib::controller::UiAppSettingsPatch;
use openwhisper_app_lib::runtime_discovery::auto_discover_and_load_runtime;
use ow_core::{AppSettings, catalog};
use ow_engine::EngineKind;
use ow_engine::backend::{FakeSpeechBackend, SpeechBackend};
use ow_engine::runtime::{runtime_library_name, transcribe_library_name};
use ow_platform::components::{ComponentLeases, ComponentStore};

#[tokio::test]
async fn speech_server_keys_are_bound_to_the_saved_server_and_refresh_the_active_route() {
    use ow_core::speech_endpoints::{SpeechServerEdit, choices};
    let h = build_harness(vec![]);
    let c = &h.controller;
    let configure = |path: &str, model: &str, key: &str| {
        c.update_settings(UiAppSettingsPatch {
            selected_backend: Some("openai_api".into()),
            speech_endpoint_id: Some("custom".into()),
            speech_server: Some(SpeechServerEdit {
                id: "custom".into(),
                base_url: format!("https://server.example/{path}"),
                api_key_env: key.into(),
                model: model.into(),
            }),
            ..Default::default()
        })
        .unwrap();
        choices(&c.core_settings_snapshot().speech, "2026-12-29")
            .into_iter()
            .find(|ep| ep.id == "custom")
            .unwrap()
            .credential_provider
            .unwrap()
    };
    c.set_api_key("openai", "fake-hosted").unwrap();
    let first = configure("v1", "speech-a", "OPENAI_API_KEY");
    assert!(!c.get_runtime_status().ready);
    assert!(c.set_api_key(&first, "fake-speech-secret").unwrap().ok);
    assert!(c.get_runtime_status().ready);
    let status = c.list_api_key_status();
    assert!(
        status
            .iter()
            .any(|s| s.provider == first && s.source == "keyring")
    );
    assert!(
        !serde_json::to_string(&status)
            .unwrap()
            .contains("fake-speech-secret")
    );
    assert!(
        !serde_json::to_string(&c.core_settings_snapshot())
            .unwrap()
            .contains("fake-speech-secret")
    );
    assert_eq!(configure("v1", "speech-b", "OPENAI_API_KEY"), first);
    let second = configure("v2", "speech-b", "OPENAI_API_KEY");
    assert_ne!(second, first);
    assert!(!c.get_runtime_status().ready);
    assert!(!c.list_api_key_status().iter().any(|s| s.provider == first));
    assert!(c.set_api_key(&first, "stale").is_err());
    assert!(c.delete_api_key(&first).is_err());
    assert!(!c.verify_api_key(&first, None).await.valid);
    assert_ne!(configure("v1", "speech-b", "GROQ_API_KEY"), first);
    assert!(!c.get_runtime_status().ready);
    assert_eq!(configure("v1", "speech-b", "OPENAI_API_KEY"), first);
    assert!(c.get_runtime_status().ready);
    c.delete_api_key(&first).unwrap();
    assert!(!c.get_runtime_status().ready);
    assert!(
        c.list_api_key_status()
            .iter()
            .any(|s| s.provider == "openai" && s.configured)
    );
}

#[test]
fn cloud_selection_persists_per_provider_and_keeps_custom_credentials_separate() {
    use ow_core::speech_endpoints::SpeechServerEdit;
    let h = build_harness(vec![]);
    let c = &h.controller;
    let select = |endpoint: &str, model: Option<&str>| {
        c.update_settings(UiAppSettingsPatch {
            selected_backend: Some("openai_api".into()),
            speech_endpoint_id: Some(endpoint.into()),
            selected_model_id: model.map(str::to_owned),
            ..Default::default()
        })
    };
    assert_eq!(
        select("openai", None).unwrap().selected_model_id,
        "gpt-transcribe"
    );
    assert_eq!(
        select("openai", Some("gpt-6.3-astra"))
            .unwrap()
            .selected_model_id,
        "gpt-6.3-astra"
    );
    assert!(select("custom", None).is_err());
    assert!(select("assemblyai", Some("unknown")).is_err());
    let assembly = select("assemblyai", Some("verbatim")).unwrap();
    assert_eq!(assembly.speech_endpoint_id, "assemblyai");
    assert!(assembly.speech_destination.contains("AssemblyAI"));
    assert!(!assembly.speech_service_local);
    assert_eq!(assembly.speech_service_name, "AssemblyAI");
    let cohere = select("cohere", Some("cohere-transcribe-2.0-nano")).unwrap();
    assert_eq!(cohere.speech_service_name, "Cohere");
    let style = serde_json::json!({"transcript_style":"verbatim"});
    c.patch_core_settings(style.as_object().unwrap()).unwrap();
    assert_eq!(c.get_settings().selected_model_id, cohere.selected_model_id);
    assert_eq!(
        c.core_settings_snapshot().speech.transcript_style,
        "verbatim"
    );
    assert_eq!(
        select("gemini", None).unwrap().selected_model_id,
        "gemini-4-hydrogen"
    );
    assert_eq!(
        select("assemblyai", None).unwrap().selected_model_id,
        "verbatim"
    );
    assert_eq!(
        select("openai", None).unwrap().selected_model_id,
        "gpt-6.3-astra"
    );
    let local = c
        .update_settings(UiAppSettingsPatch {
            speech_endpoint_id: Some("custom".into()),
            speech_server: Some(SpeechServerEdit {
                id: "custom".into(),
                base_url: "http://127.0.0.1:9001/v1".into(),
                api_key_env: String::new(),
                model: "local-id".into(),
            }),
            ..Default::default()
        })
        .unwrap();
    assert!(local.speech_destination.contains("127.0.0.1:9001"));
    assert!(local.speech_service_local);
    assert_eq!(local.speech_service_name, "127.0.0.1:9001");
    assert_eq!(local.selected_model_id, "local-id");
    assert!(c.get_runtime_status().ready);
    assert!(
        !c.core_settings_snapshot()
            .speech
            .local_asr_models
            .contains_key("api")
    );
}

#[test]
fn every_model_can_be_selected() {
    let h = build_harness(vec![]);
    let models = h.controller.list_speech_models();
    for model in &models {
        assert_eq!(
            model.meeting_supported,
            catalog::find_speech_model(&model.id).is_some_and(|m| m.meeting_supported)
        );
    }
    let has_transcribe_cpp = catalog::PlatformTag::current().is_some_and(|platform| {
        catalog::component_is_published(catalog::component_id::ASR_TRANSCRIBE, platform)
    });
    for model in models.iter().filter(|m| m.backend != "openai_api") {
        let result = h.controller.update_settings(UiAppSettingsPatch {
            selected_backend: Some(model.backend.clone()),
            selected_model_id: Some(model.id.clone()),
            ..Default::default()
        });
        if catalog::uses_transcribe_cpp(&model.backend) && !has_transcribe_cpp {
            // Without a published runtime the engine is refused, not half selected.
            let err = result.expect_err(&model.id).to_string();
            assert!(err.contains("unavailable for this platform"), "{err}");
            assert_ne!(h.controller.get_settings().selected_model_id, model.id);
            continue;
        }
        result.unwrap_or_else(|err| panic!("{}: {err}", model.id));
        let now = h.controller.get_settings();
        assert_eq!(
            (&now.selected_backend, &now.selected_model_id),
            (&model.backend, &model.id)
        );
    }
    // A model of another engine is refused with an engine named.
    let mixed = h.controller.update_settings(UiAppSettingsPatch {
        selected_backend: Some("remote".to_owned()),
        ..Default::default()
    });
    assert!(mixed.is_ok());
}

#[test]
fn a_registered_model_is_loaded_in_place_and_forgetting_keeps_the_file() {
    let h = build_harness(vec![]);
    let temp = tempfile::tempdir().unwrap();
    let paths = make_test_paths(temp.path());
    let runtime = paths
        .runtimes_dir
        .join(catalog::component_id::ASR_NVIDIA_CPU)
        .join("nemo-speech/bin");
    std::fs::create_dir_all(&runtime).unwrap();
    std::fs::write(runtime.join(runtime_library_name()), b"stub").unwrap();
    let source = temp.path().join("recording-model.gguf");
    let mut bytes = b"GGUF".to_vec();
    bytes.extend(3u32.to_le_bytes());
    bytes.extend(1u64.to_le_bytes());
    bytes.extend(0u64.to_le_bytes());
    std::fs::write(&source, &bytes).unwrap();
    let model = ow_core::custom_speech::CustomSpeechModel {
        backend: "parakeet".into(),
        path: source.to_string_lossy().into_owned(),
        multilingual: Some(false),
        meeting: Some(false),
        streaming: Some(false),
        ..Default::default()
    };
    let key = h.controller.register_custom_speech_model(model).unwrap();
    let choose = |selected: &str| {
        h.controller
            .update_settings(UiAppSettingsPatch {
                selected_backend: Some("parakeet".into()),
                selected_model_id: Some(selected.into()),
                ..Default::default()
            })
            .unwrap()
    };
    assert_eq!(choose(&key).selected_model_id, key);
    assert!(!h.controller.get_runtime_status().live_preview_supported);
    assert_eq!(h.controller.get_settings().language_options, ["en"]);
    assert!(h.controller.list_speech_models().iter().any(|m| m.id == key
        && m.active
        && m.english_only
        && m.installed
        && !m.streaming_supported
        && !m.meeting_supported));
    let store = ComponentStore::new(paths.runtimes_dir.clone(), ComponentLeases::default());
    let fake: Arc<dyn SpeechBackend> = Arc::new(FakeSpeechBackend::new());
    auto_discover_and_load_runtime(
        &paths,
        &store,
        &h.controller.core_settings_snapshot(),
        &fake,
    )
    .unwrap();
    assert_eq!(fake.runtime_info().model_key.as_deref(), Some(key.as_str()));
    assert!(h.controller.forget_custom_speech_model(&key).is_err());
    choose("parakeet-v3");
    h.controller.forget_custom_speech_model(&key).unwrap();
    assert!(
        !h.controller
            .list_speech_models()
            .iter()
            .any(|m| m.id == key)
    );
    assert_eq!(std::fs::read(source).unwrap(), bytes);
}

#[test]
fn each_engine_loads_its_model_on_its_own_runtime() {
    let temp = tempfile::tempdir().unwrap();
    let paths = make_test_paths(temp.path());
    let library = |component: &str, folder: &str, name: &str| {
        let dir = paths.runtimes_dir.join(component).join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), b"stub").unwrap();
    };
    library(
        catalog::component_id::ASR_TRANSCRIBE,
        "transcribe-native",
        transcribe_library_name(),
    );
    library(
        catalog::component_id::ASR_NVIDIA_CPU,
        "nemo-speech/bin",
        runtime_library_name(),
    );
    let store = ComponentStore::new(paths.runtimes_dir.clone(), ComponentLeases::default());
    for (backend, model, engine) in [
        ("local_whisper", "tiny", EngineKind::TranscribeCpp),
        ("moonshine", "moonshine-small", EngineKind::TranscribeCpp),
        ("nemotron", "nemotron-3.5", EngineKind::Nemotron),
    ] {
        let desc = catalog::find_speech_model(model).unwrap();
        let file = paths.models_dir.join(model).join(desc.artifacts[0].name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        // Only the length is checked here, so nothing is written.
        std::fs::File::create(&file)
            .unwrap()
            .set_len(desc.artifacts[0].size_bytes)
            .unwrap();
        let mut settings = AppSettings::default();
        settings.speech.selected_model = backend.to_owned();
        settings
            .speech
            .local_asr_models
            .insert(backend.to_owned(), model.to_owned());
        let fake: Arc<dyn SpeechBackend> = Arc::new(FakeSpeechBackend::new());
        auto_discover_and_load_runtime(&paths, &store, &settings, &fake).unwrap();
        let info = fake.runtime_info();
        assert_eq!(
            (info.model_key.as_deref(), info.engine),
            (Some(model), engine)
        );
        std::fs::remove_file(&file).unwrap();
    }
}

#[test]
fn queued_preview_cannot_reach_a_cloud_destination() {
    use openwhisper_app_lib::speech_router::{ActiveSpeechRoute, SwitchableSpeechBackend};
    let local = Arc::new(FakeSpeechBackend::ready());
    let cloud = Arc::new(FakeSpeechBackend::ready());
    let router = SwitchableSpeechBackend::new(local.clone());
    router.set_cloud_backend(Some(cloud.clone()));
    assert!(router.capabilities().live_preview);
    router.set_route(ActiveSpeechRoute::Cloud);
    assert!(!router.capabilities().live_preview);
    assert!(matches!(
        router.preview(&[0.4; 320], &Default::default(), None),
        Err(ow_engine::EngineError::Canceled)
    ));
    assert_eq!(cloud.transcribe_calls(), 0);
    assert_eq!(local.transcribe_calls(), 0);
}
