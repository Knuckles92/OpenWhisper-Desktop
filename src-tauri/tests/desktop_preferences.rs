//! Isolated desktop profiles. No real window or device is required.
#[allow(dead_code)]
mod common;

use openwhisper_app_lib::bootstrap::{BootstrapOptions, run_bootstrap};
use openwhisper_app_lib::controller::UiAppSettingsPatch;
use ow_core::settings::AppSettings;
use ow_core::window_layout::{DesktopMode, GuidedSetup, HostView};
use serde_json::json;

#[test]
fn mcp_immediate_preferences_reach_the_desktop_and_leave_host_mode_alone() {
    let h = common::make_harness(vec![], true);
    let ctrl = &h.controller;
    let changes = serde_json::from_value(json!({
        "compact_mode": true, "ui_theme": "light", "ui_font_scale": 115,
        "recording_trigger_mode": "push_hold", "streaming_enabled": true,
        "streaming_overlay_font_size": 23, "streaming_overlay_layout": "footer",
        "recording_overlay_look": "wave", "recording_overlay_dot": false,
        "recording_overlay_text": true, "recording_overlay_clock": false,
        "show_transcription_progress": false,
        "transcript_cleanup_enabled": true, "transcript_cleanup_level": "high"
    }))
    .unwrap();
    assert!(ctrl.apply_raw_settings_changes(&changes).is_err());
    assert!(h.emitter.events().iter().all(|e| e.0 != "window:control"));

    ctrl.update_settings(UiAppSettingsPatch {
        mcp_allow_write_tools: Some(true),
        ..Default::default()
    })
    .unwrap();
    let mut grants = json!({});
    for key in changes.keys() {
        grants[key] = json!(true);
    }
    ctrl.patch_core_settings(
        json!({"mcp_writable_settings": grants})
            .as_object()
            .unwrap(),
    )
    .unwrap();
    ctrl.apply_raw_settings_changes(&changes).unwrap();
    assert_eq!(
        ctrl.get_core_settings()["show_transcription_progress"],
        false
    );
    let raw = std::fs::read_to_string(ctrl.paths().settings_file()).unwrap();
    let reopened = AppSettings::from_json_str(&raw).unwrap();
    assert!(!reopened.appearance.show_transcription_progress);
    let (_, prefs) = h
        .emitter
        .events()
        .into_iter()
        .rev()
        .find(|(name, _)| name == "openwhisper://settings-updated")
        .unwrap();
    assert_eq!(prefs["desktopMode"], "compact");
    assert_eq!(prefs["themeMode"], "light");
    assert_eq!(prefs["fontScale"], 115);
    assert_eq!(prefs["recordMode"], "hold");
    assert_eq!(prefs["streamingEnabled"], true);
    assert_eq!(prefs["previewFontSizePt"], 23);
    assert_eq!(prefs["previewLayout"], "bottom_bar");
    assert_eq!(prefs["overlayLook"], "wave");
    assert_eq!(
        prefs["overlayLabelParts"],
        json!({"dot":false,"status":true,"timer":false})
    );
    assert_eq!(prefs["cleanupEnabled"], true);
    assert_eq!(prefs["cleanupPreset"], "high");

    let compact = |value| {
        ctrl.apply_raw_settings_changes(&[("compact_mode".to_owned(), json!(value))].into())
            .unwrap();
    };
    compact(false);
    assert_eq!(ctrl.get_settings().desktop_mode, DesktopMode::Normal);
    ctrl.update_settings(UiAppSettingsPatch {
        desktop_mode: Some(DesktopMode::Host),
        ..Default::default()
    })
    .unwrap();
    compact(true);
    assert_eq!(ctrl.get_settings().desktop_mode, DesktopMode::Host);
    let actions: Vec<_> = h
        .emitter
        .events()
        .into_iter()
        .filter(|(name, _)| name == "window:control")
        .map(|(_, event)| {
            assert_eq!(event["saved"], true);
            event["action"].clone()
        })
        .collect();
    assert_eq!(
        actions,
        [json!("set_compact_mode"), json!("set_normal_mode")]
    );
}

#[test]
fn imported_progress_choice_controls_dictation_and_upload_without_hiding_stages() {
    use openwhisper_app_lib::controller::UiUploadFileInput;
    use ow_engine::Transcript;

    let settings = AppSettings::from_json_str(r#"{"show_transcription_progress":false}"#).unwrap();
    let (audio, input) = ow_audio::FakeAudioBackend::manual(16_000, 1);
    let h = common::with_initial_settings(
        tempfile::tempdir().unwrap(),
        vec![],
        false,
        audio,
        None,
        settings,
    );
    let ctrl = &h.controller;
    h.speech.set_progress_steps(2);
    for show in [false, true] {
        if show {
            ctrl.patch_core_settings(
                json!({"show_transcription_progress":true})
                    .as_object()
                    .unwrap(),
            )
            .unwrap();
        }
        for _ in 0..2 {
            h.speech.push_response(Ok(Transcript {
                text: "A test".into(),
                ..Default::default()
            }));
        }
        let start = h.emitter.events().len();
        ctrl.start_dictation().unwrap();
        assert!(input.push_frames(vec![0.2; 4000]));
        let entry = ctrl.stop_dictation().unwrap().entry.unwrap();
        let events = h.emitter.events();
        let take = &events[start..];
        assert!(take.iter().any(|(name, e)| {
            name == "overlay:state" && e["processingStage"] == "transcribing"
        }));
        assert_eq!(
            take.iter()
                .any(|(name, e)| name == "dictation:progress" && e["percent"] == 48),
            show
        );
        let job = UiUploadFileInput {
            request_id: None,
            file_name: "take.wav".into(),
            file_path: entry.audio_path,
            file_size_bytes: 0,
        };
        let jobs = ctrl
            .enqueue_upload_files(vec![job], ctrl.get_settings().selected_model_id)
            .unwrap();
        assert_eq!(jobs[0].status, "completed");
        let events = h.emitter.events();
        let reports = events
            .iter()
            .filter(|(name, e)| {
                name == "upload:progress"
                    && e["jobId"] == jobs[0].id
                    && e["status"] == "transcribing"
            })
            .map(|(_, e)| e["progress"].as_u64().unwrap())
            .collect::<Vec<_>>();
        assert!(reports.contains(&5) && reports.contains(&95));
        assert_eq!(reports.iter().any(|n| (10..95).contains(n)), show);
    }
}

#[test]
fn first_launch_remains_pending_across_database_creation_and_old_notes_are_respected() {
    for with_notes in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let paths = common::make_test_paths(temp.path());
        let expected = if with_notes {
            std::fs::write(paths.scratchpad_file(), "Earlier notes").unwrap();
            GuidedSetup::Existing
        } else {
            GuidedSetup::Pending
        };
        let options = BootstrapOptions {
            paths_override: Some(paths.clone()),
            acquire_single_instance: false,
            ..Default::default()
        };
        for _ in 0..2 {
            let context = run_bootstrap(options.clone()).unwrap();
            assert_eq!(context.settings.general.setup_state(), expected);
            assert!(paths.database_file().exists());
        }
    }
}

#[test]
fn changing_meeting_providers_restores_their_own_model_without_changing_cleanup() {
    let h = common::make_harness(vec![], true);
    let before = h.controller.get_settings();
    let choose = |provider: &str, model: Option<&str>| {
        h.controller
            .update_settings(UiAppSettingsPatch {
                meeting_llm_provider: Some(provider.into()),
                meeting_llm_model: model.map(str::to_owned),
                ..Default::default()
            })
            .unwrap()
    };
    choose("ollama", Some("local-model"));
    choose("openai", Some("my-chat-model"));
    assert_eq!(choose("ollama", None).meeting_llm_model, "local-model");
    assert_eq!(choose("openai", None).meeting_llm_model, "my-chat-model");
    assert_eq!(
        h.controller.get_settings().cleanup_model,
        before.cleanup_model
    );
    let raw = std::fs::read_to_string(h.controller.paths().settings_file()).unwrap();
    let reopened = AppSettings::from_json_str(&raw).unwrap();
    assert_eq!(
        reopened.meetings.meeting_model_memory["ollama"],
        "local-model"
    );
}

#[test]
fn desktop_choices_survive_reopen_and_completed_setup_cannot_be_skipped_again() {
    let h = common::make_harness(vec![], true);
    let ctrl = &h.controller;
    for state in [
        GuidedSetup::Started,
        GuidedSetup::Skipped,
        GuidedSetup::Completed,
    ] {
        let returned = ctrl
            .update_settings(UiAppSettingsPatch {
                guided_setup_state: Some(state),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(returned.guided_setup_state, state);
    }
    let patch = serde_json::from_value(serde_json::json!({
        "desktopMode": "host", "hostView": "map", "whatsNewSeen": "2026-12-26",
        "walkthroughIntroSeen": true, "walkthroughClosed": "last",
        "guidedSetupState": "skipped", "scratchpadAlwaysOnTop": false,
        "updateRestartPromptEnabled": false
    }))
    .unwrap();
    ctrl.update_settings(patch).unwrap();
    let raw = std::fs::read_to_string(ctrl.paths().settings_file()).unwrap();
    let settings = AppSettings::from_json_str(&raw).unwrap();
    assert_eq!(settings.general.desktop_mode(), DesktopMode::Host);
    assert_eq!(settings.host_view(), Some(HostView::Map));
    assert_eq!(settings.general.setup_state(), GuidedSetup::Completed);
    assert_eq!(settings.general.whats_new_seen, "2026-12-26");
    assert!(settings.walkthroughs.walkthrough_intro_seen);
    assert_eq!(settings.walkthroughs.walkthrough_closed, "last");
    assert!(!settings.general.scratchpad_always_on_top);
    assert!(!settings.updates.update_restart_prompt_enabled);
    assert!(!settings.remote.remote_host_enabled);
}
