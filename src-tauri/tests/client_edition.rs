//! An isolated installation and profile. The client should never open a
//! remote host, even when this profile was last used by the full desktop.
#[allow(dead_code)]
mod common;

use std::sync::Arc;

use openwhisper_app_lib::bootstrap::{
    BootstrapOptions, BootstrapReport, run_bootstrap, save_settings_atomic,
};
use openwhisper_app_lib::controller::UiAppSettingsPatch;
use ow_core::AppSettings;
use ow_core::window_layout::DesktopMode;
use ow_platform::edition::Edition;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_recovery_keeps_recordings_without_local_inference_or_automatic_upload() {
    use ow_core::settings::MeetingSpeakerIdBackend;
    use ow_meeting::capture::{AudioChannel, AudioFrame};
    for route in [
        MeetingSpeakerIdBackend::Local,
        MeetingSpeakerIdBackend::OpenAi,
    ] {
        let (audio, _input) = ow_audio::FakeAudioBackend::manual(16_000, 1);
        let mut settings = AppSettings::default();
        settings.meetings.meeting_speaker_id_backend = route;
        settings.meetings.meeting_end_redecode = true;
        let report = BootstrapReport {
            client_only: true,
            ..Default::default()
        };
        let h = common::with_test_report(
            tempfile::tempdir().unwrap(),
            vec![],
            false,
            audio,
            None,
            (settings, report),
            false,
        );
        let c = &h.controller;
        assert!(c.start_meeting("Live".into(), false).await.is_err());
        let session = c
            .start_meeting_capture("Audio".into(), false, true, Some(false), true)
            .await
            .unwrap();
        for channel in [AudioChannel::Me, AudioChannel::Others] {
            assert!(h.meeting_audio.push_frame(AudioFrame {
                channel,
                samples_16k: vec![0.25; 48_000],
                start_s: 0.,
                end_s: 3.,
            }));
        }
        if route == MeetingSpeakerIdBackend::OpenAi {
            // A crashed recording may already have rows from live host speech.
            c.meeting_engine()
                .active_store()
                .unwrap()
                .append_segments(vec![ow_meeting::state::StoredSegment {
                    id: "sg_prior".into(),
                    seq: 0,
                    start_s: 0.,
                    end_s: 1.,
                    text: "Already transcribed".into(),
                    channel: "mic".into(),
                    speaker_participant_id: None,
                    speaker_label: None,
                    speaker_pinned: false,
                    speaker_source: String::new(),
                }])
                .unwrap();
        }
        let id = &session.id;
        let ended = c.stop_meeting(id).await.unwrap().unwrap();
        assert_eq!(ended.status, "needs_recovery");
        let recovered = c.resolve_recoverable_meeting(id, "recover").unwrap();
        assert!(recovered.ok);
        assert!(recovered.message.contains("full edition"));
        let detail = recovered.detail.unwrap();
        assert!(detail.has_audio);
        if route == MeetingSpeakerIdBackend::OpenAi {
            assert_eq!(detail.segments.len(), 1);
            assert_eq!(detail.segments[0].text, "Already transcribed");
        } else {
            assert!(detail.segments.is_empty());
        }
        assert!(
            detail
                .finalization
                .unwrap()
                .detail
                .contains("without transcribing")
        );
        assert!(c.list_recoverable_meetings().unwrap().is_empty());
        let retry = c.rerun_meeting_step(id, "retranscribe").await.unwrap();
        assert!(!retry.ok && retry.message.contains("full edition"));
        assert_eq!(h.speech.transcribe_calls(), 0);
        c.shutdown();
    }
}

#[test]
fn startup_uses_the_installed_edition_and_ignores_profile_manifests() {
    let temp = tempfile::tempdir().unwrap();
    let paths = common::make_test_paths(temp.path());
    let install = temp.path().join("app");
    Edition::Client.write_manifest(&install).unwrap();
    Edition::Full.write_manifest(&paths.data_dir).unwrap();
    let mut settings = AppSettings::default();
    settings.general.host_mode = true;
    settings.remote.remote_host_enabled = true;
    save_settings_atomic(&paths.settings_file(), &settings).unwrap();
    let client = Edition::installed(&install) == Edition::Client;
    let context = run_bootstrap(BootstrapOptions {
        paths_override: Some(paths),
        acquire_single_instance: false,
        install_dir: Some(install),
        in_memory_db: true,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(context.report.client_only, client);
    assert_eq!(context.settings.general.host_mode, !client);
    assert_eq!(context.settings.remote.remote_host_enabled, !client);
    if client {
        assert_eq!(context.settings.speech.selected_model, "remote");
        assert!(!context.settings.meeting_on_host());
        assert_eq!(
            context.settings.meetings.meeting_speaker_id_backend,
            ow_core::settings::MeetingSpeakerIdBackend::Off
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_has_no_host_mode_or_sharing_even_with_a_direct_command() {
    let (audio, _input) = ow_audio::FakeAudioBackend::manual(16_000, 1);
    let report = BootstrapReport {
        client_only: true,
        ..Default::default()
    };
    let h = common::with_test_report(
        tempfile::tempdir().unwrap(),
        vec![],
        false,
        audio,
        None,
        (AppSettings::default(), report),
        false,
    );
    let ctrl = Arc::new(h.controller);
    let info = serde_json::to_value(ctrl.app_info()).unwrap();
    assert_eq!(info["clientOnly"], true);
    assert!(info["wayland"].is_boolean());
    #[cfg(not(target_os = "linux"))]
    assert_eq!(info["wayland"], false);
    assert_eq!(info["name"], "RustyWhisper Client");
    assert_eq!(ctrl.get_settings().selected_backend, "remote");
    assert!(ctrl.list_components().is_empty());
    assert!(!ctrl.download_component("asr-transcribe", true).started);
    assert!(!ctrl.remove_component("parakeet-v3").removed);
    assert!(ctrl.install_speaker_model(true).is_err());
    assert!(ctrl.speaker_setup().blocked.is_some());
    assert!(
        ctrl.register_custom_speech_model(Default::default())
            .unwrap_err()
            .to_string()
            .contains("full edition")
    );
    assert!(
        ctrl.update_settings(UiAppSettingsPatch {
            selected_backend: Some("parakeet".into()),
            ..Default::default()
        })
        .is_err()
    );
    for patch in [
        serde_json::json!({"meeting_speaker_id_backend":"local"}),
        serde_json::json!({"meeting_speaker_id_backend":"remote_host"}),
        serde_json::json!({"meeting_asr_model":"parakeet-v3"}),
    ] {
        assert!(
            ctrl.patch_core_settings(patch.as_object().unwrap())
                .is_err(),
            "{patch}"
        );
    }
    assert_eq!(ctrl.get_settings().selected_backend, "remote");
    assert_eq!(
        ctrl.update_settings(UiAppSettingsPatch {
            selected_backend: Some("openai_api".into()),
            ..Default::default()
        })
        .unwrap()
        .selected_backend,
        "openai_api"
    );
    assert_eq!(ctrl.reset_settings().unwrap().selected_backend, "remote");
    assert!(ctrl.get_remote_jobs().await.client_only);
    ctrl.resume_sharing();
    assert!(ctrl.set_remote_host_mode(true).await.is_err());
    for name in ["remotehost", "remote_host"] {
        assert!(ctrl.set_server_enabled(name, true).await.is_err());
    }
    assert!(!ctrl.get_server_statuses().remote_host.running);
    assert!(!ctrl.core_settings_snapshot().remote.remote_host_enabled);
    assert!(ctrl.open_remote_invite().await.is_err());
    assert!(
        ctrl.update_settings(UiAppSettingsPatch {
            desktop_mode: Some(DesktopMode::Host),
            ..Default::default()
        })
        .is_err()
    );
    assert_eq!(
        ctrl.update_settings(UiAppSettingsPatch {
            desktop_mode: Some(DesktopMode::Compact),
            ..Default::default()
        })
        .unwrap()
        .desktop_mode,
        DesktopMode::Compact
    );
}
