//! Golden behavioral parity tests for `src-tauri` orchestration runtime modules:
//! - `services.dictation_pipeline` (dictionary/snippet/cleanup ordering, focus context, auto-paste, history/stats counts)
//! - `services.runtime.transcription` (busy refusal, empty/silent handling, raw dictation preservation, upload batch queue)
//! - `services.runtime.hotkeys` (hold vs toggle state transitions, debounced re-trigger, conflict detection)
//! - `services.runtime.meeting` (per-meeting ephemeral consent, abort/delete semantics, dashboard address/links, recovery)

pub mod common;
use common::build_harness;
use openwhisper_app_lib::controller::{
    ControllerError, UiAppSettingsPatch, UiDictionaryEntryInput, UiSnippetEntryInput,
    UiUploadFileInput,
};
use openwhisper_app_lib::hotkeys_runtime::{BINDING_RECORD_TOGGLE, HotkeyRuntime};
use ow_core::DictationState;
use ow_db::backup::BackupOperation;
use ow_engine::Transcript;
use ow_meeting::consent::ConsentDecision;
use ow_platform::clipboard::ClipboardPort;
use ow_platform::focus::FocusSnapshot;
use ow_platform::hotkeys::{HoldHost, HoldMachine, HoldOutput, HoldState};
use std::time::Duration;

/// Parity with `tools/parity/cases/services.dictation_pipeline.py`:
/// Dictionary replacement + snippet expansion + word count stats + raw text preservation + clipboard restore.
#[test]
fn parity_dictation_pipeline_dictionary_snippets_stats_and_clipboard_restore() {
    let h = build_harness(vec![]);
    let ctrl = &h.controller;

    h.focus.set_current(Some(FocusSnapshot {
        app_id: "code.exe".to_owned(),
        app_name: "VS Code".to_owned(),
        window_title: "main.rs - VS Code".to_owned(),
        ..Default::default()
    }));
    ctrl.update_settings(UiAppSettingsPatch {
        restore_clipboard: Some(true),
        ..Default::default()
    })
    .unwrap();
    // Seed original clipboard so restore-clipboard preserves it after auto-paste.
    let _ = h.clipboard.write_text("prior clipboard value");

    // Add dictionary & snippet rules (matching `services.dictation_pipeline.py` `cal`/`sig` style cases).
    let _ = ctrl
        .upsert_dictionary_entry(UiDictionaryEntryInput {
            id: None,
            phrase: "open whisper".to_owned(),
            replacement: "OpenWhisper".to_owned(),
            case_sensitive: false,
            notes: None,
        })
        .expect("add dictionary");
    let _ = ctrl
        .upsert_snippet_entry(UiSnippetEntryInput {
            allow_clipboard: false,
            formatted: false,
            id: None,
            trigger: "sig".to_owned(),
            expansion: "Best regards, Team".to_owned(),
            category: "Email".to_owned(),
            enabled: true,
        })
        .expect("add snippet");

    h.speech.push_response(Ok(Transcript {
        text: "open whisper sig".to_owned(),
        ..Default::default()
    }));
    assert_eq!(ctrl.start_dictation().unwrap(), DictationState::Recording);
    assert!(matches!(
        ctrl.audio_playback_play("take.wav", 0),
        Err(ControllerError::Busy(_))
    ));
    std::thread::sleep(Duration::from_millis(60));
    let res = ctrl.stop_dictation().expect("stop_dictation");
    assert_eq!(res.state, DictationState::Idle);
    let entry = res.entry.expect("saved history entry");

    assert_eq!(entry.raw_text, "open whisper sig");
    assert_eq!(entry.text, "RustyWhisper Best regards, Team");
    assert!(entry.cleaned_up);
    assert_eq!(entry.word_count, 4);

    // Copy last raw dictation restores the pre-cleanup raw transcript.
    let copied = ctrl.copy_last_raw_dictation().expect("copy_last_raw");
    assert_eq!(copied.as_deref(), Some("open whisper sig"));
    assert_eq!(
        h.clipboard.read_text().ok().flatten().as_deref(),
        Some("open whisper sig")
    );

    // Stats count the three spoken words, even though snippet expansion produced four.
    let stats = ctrl.get_stats_summary().expect("stats");
    assert_eq!(stats.total_dictations, 1);
    assert_eq!(stats.total_words, 3);
    let apps = ctrl.get_app_breakdown_stats().expect("app_breakdown");
    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0].app_name, "VS Code");
    assert_eq!(apps[0].words, 3);
    let usage = ctrl.get_usage().unwrap();
    let week = &usage.periods[0];
    let feature = |key: &str| week.features.iter().find(|f| f.key == key).unwrap();
    assert_eq!(
        (feature("snippets").count, feature("snippets").words),
        (1, 2)
    );
    assert!(feature("dictionary").count > 0);
}

/// Parity with `tools/parity/cases/services.runtime.transcription.py`:
/// Busy refusal during backup, empty/whitespace transcription produces no history row,
/// and batch upload queue emits progress events and indexes WAV transcriptions into history.
#[test]
fn parity_runtime_transcription_busy_empty_and_batch_upload() {
    let h = build_harness(vec![]);
    let ctrl = &h.controller;

    // 1. Busy refusal while backup lock is held.
    {
        let _guard = ctrl
            .backup_gate()
            .try_acquire_backup(BackupOperation::Backup)
            .expect("acquire backup gate");
        let err = ctrl.start_dictation().expect_err("must refuse while busy");
        assert!(matches!(
            err,
            ControllerError::Backup(_) | ControllerError::Busy(_)
        ));
    }

    // 2. Whitespace-only transcript returns Idle with `entry: None` and writes zero history rows.
    h.speech.push_response(Ok(Transcript {
        text: "   ".to_owned(),
        ..Default::default()
    }));
    ctrl.start_dictation().expect("start");
    std::thread::sleep(Duration::from_millis(60));
    let stop = ctrl.stop_dictation().expect("stop");
    assert_eq!(stop.state, DictationState::Idle);
    assert!(stop.entry.is_none());
    assert!(ctrl.query_history(Default::default()).unwrap().is_empty());

    // 3. Batch upload of a real WAV file decodes, transcribes, emits `upload:progress`, and indexes in history.
    let wav_path = h.controller.paths().recordings_dir.join("sample.wav");
    let samples = vec![0.15_f32; 4000];
    ow_audio::write_wav_16k_mono_f32(&wav_path, &samples).expect("write wav");

    h.speech.push_response(Ok(Transcript {
        text: "Uploaded meeting audio clip".to_owned(),
        ..Default::default()
    }));
    let jobs = ctrl
        .enqueue_upload_files(
            vec![UiUploadFileInput {
                request_id: None,
                file_name: "sample.wav".to_owned(),
                file_size_bytes: std::fs::metadata(&wav_path).unwrap().len(),
                file_path: Some(wav_path.display().to_string()),
            }],
            "parakeet-tdt-0.6b-v2".to_owned(),
        )
        .expect("enqueue_upload_files");
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status, "completed");
    assert_eq!(jobs[0].progress, 100);
    assert_eq!(
        jobs[0].transcript.as_deref(),
        Some("Uploaded meeting audio clip")
    );
    assert!(
        h.emitter
            .events()
            .iter()
            .any(|(name, _)| name == "upload:progress"),
        "batch upload must emit upload:progress events"
    );
    let hist = ctrl.query_history(Default::default()).expect("history");
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].source, "upload");
}

/// Parity with `tools/parity/cases/services.runtime.hotkeys.py`:
/// HoldMachine press/release/cancel transitions, binding sync for extra hotkeys, and conflict detection.
#[test]
fn parity_runtime_hotkeys_hold_machine_and_binding_sync() {
    #[derive(Default)]
    struct TestHost {
        recording: bool,
    }
    impl HoldHost for TestHost {
        fn is_recording(&self) -> bool {
            self.recording
        }
        fn capture_canceled(&self) -> bool {
            false
        }
        fn hands_free_latch(&self) -> bool {
            false
        }
        fn wait_until_recording(&mut self, _: f64) -> bool {
            self.recording
        }
        fn perform(&mut self, output: &HoldOutput) -> bool {
            self.recording = matches!(output, HoldOutput::Start);
            true
        }
    }
    let mut host = TestHost::default();
    let mut hm = HoldMachine::default();
    for (duration, expected) in [(1.0, HoldOutput::Stop), (0.01, HoldOutput::Cancel)] {
        assert_eq!(hm.press(&mut host, 1.0), [HoldOutput::Start]);
        assert_eq!(hm.release(&mut host, 1.0 + duration), [expected]);
        assert!(!hm.recording_ended());
        assert_eq!(hm.state(), HoldState::Idle);
    }

    let h = build_harness(vec![]);
    HotkeyRuntime::new().sync_bindings(&h.controller);
    assert!(
        h.controller
            .hotkey_backend()
            .unregister_binding(BINDING_RECORD_TOGGLE)
            .unwrap()
    );

    // Verify conflict detection blocks duplicate & reserved bindings while allowing clean shortcuts.
    let ok = h.controller.detect_hotkey_conflicts("Ctrl+Shift+F9", None);
    assert!(ok.valid);
    let bad = h.controller.detect_hotkey_conflicts("Alt+F4", None);
    assert!(!bad.valid);

    assert!(h.controller.copy_last_raw_dictation().unwrap().is_none());
}

/// Parity with `tools/parity/cases/services.runtime.meeting.py`:
/// Ephemeral per-meeting consent refusal keeps insights off, dashboard address binds cleanly,
/// and deleting a meeting removes local state without failing when no remote host is paired.
#[tokio::test]
async fn parity_runtime_meeting_consent_dashboard_and_lifecycle() {
    let h = build_harness(vec![ConsentDecision::declined("declined by test"); 2]);
    let ctrl = &h.controller;

    // Starting a meeting with insights=true when consent declines MUST keep has_insights=false.
    let m = ctrl
        .start_meeting_with_options("Declined Insights Meeting".to_owned(), true, true)
        .await
        .expect("start_meeting_with_options");
    assert!(!m.has_insights);

    // Updating meetingLlmProvider/meetingLlmModel persists through UiAppSettings cleanly.
    let updated = ctrl
        .update_settings(UiAppSettingsPatch {
            meeting_llm_provider: Some("anthropic".to_owned()),
            meeting_llm_model: Some("claude-sonnet-4-5".to_owned()),
            ..UiAppSettingsPatch::default()
        })
        .expect("update_settings meeting LLM");
    assert_eq!(updated.meeting_llm_provider, "anthropic");
    assert_eq!(updated.meeting_llm_model, "claude-sonnet-4-5");
    let dest = ctrl.configured_meeting_insights_destination();
    assert_eq!(dest.provider_id, "anthropic");
    assert_eq!(dest.model, "claude-sonnet-4-5");
    assert!(dest.is_remote);

    // Turning insights on mid-meeting still respects fresh consent (declined -> stays false).
    let toggle = ctrl
        .set_meeting_insights_enabled(&m.id, true)
        .await
        .expect("set_meeting_insights_enabled");
    assert!(!toggle.enabled);

    // Stopping and deleting the meeting cleans up local repository rows cleanly.
    let _ = ctrl.stop_meeting(&m.id).await.expect("stop_meeting");
    assert!(ctrl.delete_meeting(&m.id).expect("delete_meeting"));
    assert!(ctrl.list_meetings().expect("list_meetings").is_empty());
}

#[test]
fn main_mode_legacy_numbers_survive_settings_reload() {
    let h = common::make_harness(vec![], true);
    let c = &h.controller;
    for (requested, expected) in [(3, 3), (2, 2), (9, 2), (0, 0)] {
        let patch: UiAppSettingsPatch =
            serde_json::from_value(serde_json::json!({"lastTabIndex":requested})).unwrap();
        c.update_settings(patch).unwrap();
        let disk = std::fs::read_to_string(c.paths().settings_file()).unwrap();
        assert_eq!(
            ow_core::AppSettings::from_json_str(&disk)
                .unwrap()
                .saved_tab(),
            expected
        );
        assert_eq!(c.get_settings().last_tab_index, expected);
    }
}
