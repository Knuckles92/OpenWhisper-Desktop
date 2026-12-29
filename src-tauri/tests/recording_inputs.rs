//! No operating system audio access. The fake backend can lose or re-index inputs.
#[allow(dead_code)]
mod common;

use openwhisper_app_lib::bootstrap::load_settings_resilient;
use openwhisper_app_lib::controller::{AppController, UiAppSettings, UiAppSettingsPatch};
use ow_audio::{AudioBackend, FakeAudioBackend};
use ow_core::AppSettings;
use serde_json::{Value, json};

fn patch(controller: &AppController, changes: Value) -> UiAppSettings {
    let patch: UiAppSettingsPatch = serde_json::from_value(changes).unwrap();
    controller.update_settings(patch).unwrap()
}

fn harness(settings: AppSettings) -> common::TestHarness {
    let (audio, _) = FakeAudioBackend::manual(16_000, 1);
    common::with_initial_settings(
        tempfile::tempdir().unwrap(),
        vec![],
        true,
        audio,
        None,
        settings,
    )
}

#[test]
fn recording_inputs_promote_keep_backups_and_clear_all_on_default() {
    let mut settings = AppSettings::default();
    let key = |name: &str| json!({"name":name,"hostapi":"MME"});
    settings.audio.audio_input_device = Some(json!(6));
    settings.audio.audio_input_priority = vec![key("Desk"), key("Travel"), key("USB"), key("USB")];
    let h = harness(settings);
    let c = &h.controller;
    let mut mic = h.audio.list_input_devices().unwrap().remove(0);
    mic.name = "USB".into();
    mic.host_api = "WASAPI".into();
    h.audio.set_input_devices(vec![mic.clone()]);
    let initial = c.get_settings();
    let backups = initial.audio_input_priority;
    assert_eq!(backups.len(), 2);
    let usb = c.list_audio_devices().unwrap().remove(0).id;
    assert_eq!(backups[1], usb);
    let next = patch(c, json!({"audioInputDeviceId":usb}));
    let desk = initial.audio_input_device_id.unwrap();
    assert_eq!(
        next.audio_input_priority,
        [desk.clone(), backups[0].clone()]
    );
    let stored = c.core_settings_snapshot().audio;
    assert!(stored.audio_input_device.is_none());
    assert_eq!(
        stored.audio_input_priority,
        [key("USB"), key("Desk"), key("Travel")]
    );
    let edited = patch(c, json!({"audioInputPriority":[backups[0],usb,desk,desk]}));
    assert_eq!(edited.audio_input_priority, [backups[0].clone(), desk]);
    h.audio.set_input_devices(vec![]);
    assert!(c.list_audio_devices().unwrap().is_empty());
    let file = c.paths().settings_file();
    drop(h.controller);
    let mut warnings = Vec::new();
    let reloaded = load_settings_resilient(&file, &mut warnings);
    assert!(warnings.is_empty(), "{warnings:?}");
    let h = common::with_initial_settings(h._temp, vec![], true, h.audio, None, reloaded);
    let c = &h.controller;
    assert_eq!(
        c.get_settings().audio_input_priority,
        edited.audio_input_priority
    );
    assert_eq!(c.get_settings().audio_input_device_id.as_ref(), Some(&usb));
    mic.id = "different-index".into();
    mic.name = "2- USB".into();
    h.audio.set_input_devices(vec![mic]);
    assert_eq!(c.list_audio_devices().unwrap()[0].id, usb);
    assert_eq!(c.start_mic_test(Some(usb)).unwrap().device_name, "USB");
    c.stop_mic_test();
    let default = patch(
        c,
        json!({"audioInputDeviceId":null,"audioInputPriority":backups}),
    );
    assert!(default.audio_input_device_id.is_none());
    assert!(default.audio_input_priority.is_empty());
    assert!(
        c.core_settings_snapshot()
            .audio
            .audio_input_priority
            .is_empty()
    );
    let reopened = load_settings_resilient(&file, &mut warnings);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(reopened.audio.audio_input_priority.is_empty());
    assert!(reopened.audio.audio_input_device.is_none());
}

#[test]
fn recording_inputs_old_rust_id_tracks_replug_and_missing_primary_uses_backup() {
    let mut settings = AppSettings::default();
    settings.audio.audio_input_device = Some(json!("input:WASAPI:19:Desk: USB"));
    settings.audio.audio_input_priority = vec![json!("Headset")];
    let h = harness(settings);
    let c = &h.controller;
    let mut headset = h.audio.list_input_devices().unwrap().remove(0);
    headset.name = "Headset".into();
    let mut desk = headset.clone();
    desk.name = "Desk: USB".into();
    desk.host_api = "WASAPI".into();
    desk.id = "input:WASAPI:2:Desk: USB".into();
    desk.is_default = false;
    let id = c.get_settings().audio_input_device_id;
    h.audio.set_input_devices(vec![headset.clone()]);
    assert_eq!(c.start_mic_test(id.clone()).unwrap().device_name, "Headset");
    c.stop_mic_test();
    h.audio.set_input_devices(vec![headset, desk]);
    assert_eq!(c.start_mic_test(id).unwrap().device_name, "Desk: USB");
    c.stop_mic_test();
}

#[test]
fn recording_inputs_follow_engine_clears_override_and_preserves_upload_language() {
    let mut settings = AppSettings::default();
    settings.speech.selected_model = "nemotron".into();
    settings.speech.local_asr_language = "fr".into();
    let h = harness(settings);
    let c = &h.controller;
    let selected = patch(c, json!({"activeLanguage":"es"}));
    assert_eq!(selected.language, "es");
    assert_eq!(selected.engine_language, "fr");
    let restored = patch(c, json!({"activeLanguage":""}));
    assert_eq!(restored.language, "fr");
    assert_eq!(restored.active_language, "");
    assert_eq!(restored.dictation_languages, ["fr", "es"]);
    assert_eq!(c.core_settings_snapshot().speech.local_asr_language, "fr");
    assert_eq!(patch(c, json!({"language":"ru"})).language, "ru");
}

#[test]
fn recording_inputs_loss_switches_then_saves_partial_audio_for_retry_without_paste() {
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    let (audio, injector) = FakeAudioBackend::manual(16_000, 1);
    let mut desk = audio.list_input_devices().unwrap().remove(0);
    desk.name = "Desk".into();
    let mut usb = desk.clone();
    usb.id = "usb".into();
    usb.name = "USB".into();
    usb.is_default = false;
    audio.set_input_devices(vec![usb, desk]);
    let mut settings = AppSettings::default();
    settings.audio.audio_input_priority = vec![json!("USB")];
    let h = common::with_initial_settings(
        tempfile::tempdir().unwrap(),
        vec![],
        true,
        audio,
        None,
        settings,
    );
    let controller = Arc::new(h.controller);
    controller.enable_capture_recovery();
    controller.start_dictation().unwrap();
    assert!(injector.push_frames(vec![0.2; 1600]));
    assert!(injector.trigger_error("first disconnected"));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !h.emitter.events().iter().any(|(name, payload)| {
        name == "overlay:state" && payload["noticeText"] == "Switched to Desk"
    }) {
        assert!(Instant::now() < deadline, "{:?}", h.emitter.events());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        controller.get_dictation_state(),
        ow_core::DictationState::Recording
    );
    assert!(injector.push_frames(vec![-0.2; 1600]));
    assert!(injector.trigger_error("last disconnected"));
    let deadline = Instant::now() + Duration::from_secs(5);
    while controller.get_dictation_state() != ow_core::DictationState::Idle {
        assert!(Instant::now() < deadline, "capture did not stop");
        std::thread::sleep(Duration::from_millis(10));
    }
    let rows = controller.query_history(Default::default()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].source, "failed_recording");
    assert_eq!(rows[0].duration_ms, 450);
    assert!(std::path::Path::new(rows[0].audio_path.as_ref().unwrap()).is_file());
    assert!(controller.recover_unacknowledged_recordings().is_empty());
    assert_eq!(h.speech.transcribe_calls(), 0);
    assert!(h.keys.actions().is_empty());
}
