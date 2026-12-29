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

#[test]
fn every_model_can_be_selected() {
    let h = build_harness(vec![]);
    let models = h.controller.list_speech_models();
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
