//! Simulate completion after a verified install without any real downloads.
mod common;

use common::build_harness;
use openwhisper_app_lib::controller::UiAppSettingsPatch;
use ow_core::catalog::{component_id::*, find_speech_model};
use ow_engine::backend::SpeechBackend;
use ow_engine::runtime::runtime_library_name;

#[test]
fn selected_at_completion_and_only_after_both_packages_in_either_order() {
    for runtime_first in [true, false] {
        let h = build_harness(vec![]);
        let c = &h.controller;
        let key = "parakeet-v3";
        c.update_settings(UiAppSettingsPatch {
            selected_backend: Some("parakeet".into()),
            selected_model_id: Some(key.into()),
            compute_device: Some("cpu".into()),
            ..Default::default()
        })
        .unwrap();
        h.speech.unload().unwrap();
        let calls = h.speech.load_calls();
        let install_runtime = || {
            let dir = c
                .paths()
                .runtimes_dir
                .join(ASR_NVIDIA_CPU)
                .join("nemo-speech/bin");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(runtime_library_name()), b"fake").unwrap();
        };
        let install_model = || {
            let desc = find_speech_model(key).unwrap();
            let file = desc
                .artifacts
                .iter()
                .find(|a| a.name.ends_with(".gguf"))
                .unwrap();
            let path = c.paths().models_dir.join(key).join(file.name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::File::create(path)
                .unwrap()
                .set_len(file.size_bytes)
                .unwrap();
        };
        if runtime_first {
            install_runtime();
            c.activate_installed_speech(ASR_NVIDIA_CPU);
            install_model();
        } else {
            install_model();
            c.activate_installed_speech(key);
            install_runtime();
        }
        for unrelated in ["tiny", ASR_TRANSCRIBE, ASR_NVIDIA_CUDA, ONNXRUNTIME_CPU] {
            c.activate_installed_speech(unrelated);
        }
        assert_eq!(h.speech.load_calls(), calls);
        c.activate_installed_speech(if runtime_first { key } else { ASR_NVIDIA_CPU });
        c.activate_installed_speech(key);
        assert_eq!(h.speech.load_calls(), calls + 1);
        assert_eq!(c.get_runtime_status().loaded_model_id.as_deref(), Some(key));
        assert!(c.get_runtime_status().ready);
    }
}
