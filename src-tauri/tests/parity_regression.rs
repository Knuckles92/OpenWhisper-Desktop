//! Desired desktop contracts. See docs/RUST_PARITY_AUDIT.md for reproduction details.
//! For the ignored interop checks set OW_QT_SOURCE to an absolute path to
//! the current Python checkout and OW_QT_PYTHON to its Python executable.
#[allow(dead_code)]
mod common;
use openwhisper_app_lib::{
    controller::{CaptureRegionInput, UiAppSettingsPatch},
    speech_router::ActiveSpeechRoute,
};
use ow_core::DictationState;
use ow_engine::Transcript;
use ow_meeting::capture::{AudioChannel, AudioFrame};
use std::{path::Path, process::Command, time::Duration};

#[test]
fn openai_selection_routes_to_cloud() {
    let h = common::build_harness(vec![]);
    let settings = h
        .controller
        .update_settings(UiAppSettingsPatch {
            selected_backend: Some("openai_api".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(settings.selected_backend, "openai_api");
    let stored = h.controller.core_settings_snapshot().speech.selected_model;
    assert_eq!(
        ActiveSpeechRoute::from_backend_setting(&stored),
        ActiveSpeechRoute::Cloud,
        "stored key {stored}"
    );
}

#[test]
fn unified_selection_uses_its_own_model_device_and_runtime() {
    use ow_core::catalog::{PlatformTag, component_id, component_is_published};
    if !PlatformTag::current()
        .is_some_and(|p| component_is_published(component_id::ASR_TRANSCRIBE, p))
    {
        return;
    }
    let h = common::with_runtime(vec![], false, true);
    let c = &h.controller;
    let s = c
        .update_settings(UiAppSettingsPatch {
            selected_model_id: Some("parakeet-110m-en".into()),
            compute_device: Some("vulkan".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(s.selected_backend, "parakeet_unified");
    assert_eq!(s.selected_model_id, "parakeet-110m-en");
    assert_eq!(s.compute_device, "vulkan");
    assert_eq!(c.get_runtime_status().runtime_name, "transcribe.cpp");
    assert!(!c.get_runtime_status().ready);
    assert!(
        c.update_settings(UiAppSettingsPatch {
            compute_device: Some("metal".into()),
            ..Default::default()
        })
        .is_err()
    );
    assert_eq!(c.get_settings().compute_device, "vulkan");
}

#[test]
fn unloaded_local_engine_blocks_start() {
    let h = common::with_runtime(vec![], false, true);
    let ctrl = &h.controller;
    assert!(!ctrl.get_runtime_status().ready);
    let start = ctrl.start_dictation();
    if start.is_ok() {
        std::thread::sleep(Duration::from_millis(100));
        let _ = ctrl.stop_dictation();
    }
    assert!(start.is_err(), "unloaded engine accepted {start:?}");
}

#[test]
fn clipboard_failure_preserves_text_and_allows_next_recording() {
    let h = common::build_harness(vec![]);
    let ctrl = &h.controller;
    ctrl.update_settings(UiAppSettingsPatch {
        auto_paste: Some(false),
        copy_to_clipboard: Some(true),
        cleanup_enabled: Some(false),
        streaming_enabled: Some(false),
        ..Default::default()
    })
    .unwrap();
    h.speech.push_response(Ok(Transcript {
        text: "Hello test".to_string(),
        ..Default::default()
    }));
    h.clipboard.fail_next_write("simulated failure");
    ctrl.start_dictation().unwrap();
    std::thread::sleep(Duration::from_millis(120));
    let result = ctrl.stop_dictation().map(|r| r.state);
    assert!(
        result
            .as_ref()
            .unwrap_err()
            .to_string()
            .contains("saved in History")
    );
    let state = ctrl.get_dictation_state();
    let busy = ctrl.busy_reasons();
    let history = ctrl.query_history(Default::default()).unwrap();
    assert!(
        state == DictationState::Idle && busy.is_empty() && history.len() == 1,
        "stop {result:?}, state {state:?}, busy {busy:?}, history rows {}",
        history.len()
    );
    assert_eq!(history[0].text, "Hello test");
    ctrl.start_dictation().unwrap();
    ctrl.stop_dictation().ok();
}

#[tokio::test]
async fn meeting_subscribes_to_both_capture_channels() {
    let h = common::build_harness(vec![]);
    for text in ["Local speaker test", "Other participant test"] {
        h.speech.push_response(Ok(Transcript {
            text: text.into(),
            ..Default::default()
        }));
    }
    let meeting = h
        .controller
        .start_meeting("audit".to_owned(), false)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let received = [AudioChannel::Me, AudioChannel::Others].map(|channel| {
        h.meeting_audio.push_frame(AudioFrame {
            channel,
            samples_16k: vec![0.2; 32000],
            start_s: 0.,
            end_s: 2.,
        })
    });
    let end = h
        .controller
        .stop_meeting(&meeting.id)
        .await
        .unwrap()
        .unwrap();
    assert!(h.speech.transcribe_calls() >= 2);
    assert!(!end.segments.is_empty());
    assert!(
        end.audio_path
            .as_deref()
            .is_some_and(|p| Path::new(p).is_file())
    );
    assert_eq!(
        received,
        [true, true],
        "status {}, segments {}, ASR calls {}",
        end.status,
        end.segments.len(),
        h.speech.transcribe_calls()
    );
}

#[test]
fn failed_transcription_can_be_retried_in_place() {
    let h = common::build_harness(vec![]);
    let ctrl = &h.controller;
    h.speech
        .push_response(Err(ow_engine::EngineError::Inference(
            "test interruption".into(),
        )));
    ctrl.start_dictation().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert!(ctrl.stop_dictation().is_err());
    let rows = ctrl.query_history(Default::default()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].source, "failed_recording");
    let path = Path::new(rows[0].audio_path.as_deref().unwrap());
    assert!(path.is_file());
    h.speech.push_response(Ok(Transcript {
        text: "Back again".into(),
        ..Default::default()
    }));
    let saved = ctrl.retry_recording(&rows[0].id).unwrap();
    assert_eq!(saved.text, "Back again");
    assert_eq!(saved.id, rows[0].id);
    assert_eq!(saved.source, "dictation");
    assert_eq!(ctrl.query_history(Default::default()).unwrap().len(), 1);
    assert!(ctrl.retry_recording(&saved.id).is_err());
    ctrl.delete_history_entry(&saved.id).unwrap();
    assert!(!path.exists());
}

#[test]
fn walkthrough_records_narration_and_respects_pause() {
    let h = common::build_harness(vec![]);
    all_narration_at_once(&h);
    let c = &h.controller;
    let id = c.start_walkthrough("Example".into()).unwrap().id;
    assert!(c.reset_settings().is_err());
    assert!(
        c.update_settings(UiAppSettingsPatch {
            selected_backend: Some("openai_api".into()),
            ..Default::default()
        })
        .is_err()
    );
    assert!(c.start_dictation().is_err());
    std::thread::sleep(Duration::from_millis(120));
    c.pause_walkthrough(&id, true).unwrap();
    assert!(c.capture_walkthrough_shot(&id, None).is_err());
    c.pause_walkthrough(&id, false).unwrap();
    c.capture_walkthrough_shot(&id, None).unwrap();
    h.speech.push_response(Ok(Transcript {
        text: "First instruction".into(),
        ..Default::default()
    }));
    let detail = c.stop_walkthrough(&id).unwrap().unwrap();
    assert!(c.walkthrough_ready().is_none(), "no card for automation");
    assert_eq!(detail.shots[0].narration, "First instruction");
    assert!(detail.writeup_markdown.contains("First instruction"));
    assert!(c.capture_walkthrough_shot(&id, None).is_err());
    assert!(c.busy_reasons().is_empty());
}

#[test]
fn uploaded_recording_is_searchable_and_uses_the_active_provider() {
    use openwhisper_app_lib::controller::UiUploadFileInput;
    let h = common::build_harness(vec![]);
    let c = &h.controller;
    h.speech.push_response(Ok(Transcript {
        text: "Original".into(),
        ..Default::default()
    }));
    c.start_dictation().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let path = c
        .stop_dictation()
        .unwrap()
        .entry
        .unwrap()
        .audio_path
        .unwrap();
    let file = UiUploadFileInput {
        request_id: None,
        file_path: Some(path),
        file_name: "example.wav".into(),
        file_size_bytes: 0,
    };
    assert!(
        c.enqueue_upload_files(vec![file.clone()], "gpt-4o-transcribe".into())
            .is_err()
    );
    h.speech.push_response(Ok(Transcript {
        text: "Uploaded recording".into(),
        ..Default::default()
    }));
    let jobs = c
        .enqueue_upload_files(vec![file], c.get_settings().selected_model_id)
        .unwrap();
    assert_eq!(jobs[0].status, "completed");
    assert!(jobs[0].file_size_bytes > 0);
    let rows = c
        .query_history(openwhisper_app_lib::controller::UiHistoryQuery {
            search: Some("Uploaded".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rows[0].id, jobs[0].id);
    assert_eq!(rows[0].source, "upload");
}

fn upload_part(
    h: &common::TestHarness,
    name: &str,
    text: &str,
) -> openwhisper_app_lib::controller::UiUploadFileInput {
    let path = h._temp.path().join(name);
    ow_audio::wav::write_wav_16k_mono_f32(&path, &vec![0.2; 16000]).unwrap();
    h.speech.push_response(Ok(Transcript {
        text: text.into(),
        ..Default::default()
    }));
    openwhisper_app_lib::controller::UiUploadFileInput {
        request_id: None,
        file_path: Some(path.display().to_string()),
        file_name: name.into(),
        file_size_bytes: 0,
    }
}

#[test]
fn upload_parts_join_before_one_profile_cleanup_and_save_once() {
    use ow_engine::batch::{BatchRelation, UploadOptions};
    let h = common::build_harness(vec![]);
    let c = &h.controller;
    c.update_settings(UiAppSettingsPatch {
        cleanup_provider: Some("ollama".into()),
        cleanup_enabled: Some(false),
        ..Default::default()
    })
    .unwrap();
    c.select_cleanup_profile("email").unwrap();
    let files = vec![
        upload_part(&h, "b.wav", " part one "),
        upload_part(&h, "a.wav", "part two"),
    ];
    h.llm.push_text_reply("Part one and part two.");
    let rows = c
        .enqueue_upload_batch(
            files,
            c.get_settings().selected_model_id,
            UploadOptions {
                relation: BatchRelation::Sequential,
                profile_id: c.list_cleanup_profiles().profiles[0].id.clone(),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(
        rows.iter()
            .all(|row| row.combined && row.status == "completed")
    );
    assert!(rows[0].transcript.is_none());
    assert_eq!(rows[0].source_part.as_deref(), Some("part one"));
    assert_eq!(rows[1].source_part.as_deref(), Some("part two"));
    assert!(!rows[0].cleanup_applied);
    assert!(rows[1].cleanup_applied);
    let progress = h.emitter.events();
    let uploads: Vec<_> = progress
        .iter()
        .filter(|(name, _)| name == "upload:progress")
        .map(|(_, payload)| payload)
        .collect();
    assert!(
        uploads
            .iter()
            .all(|payload| { payload["status"] == "completed" || payload["sourcePart"].is_null() })
    );
    assert!(uploads.iter().any(|payload| {
        payload["jobId"] == rows[1].id
            && payload["cleanupApplied"] == true
            && payload["sourcePart"] == "part two"
    }));
    assert_eq!(
        rows[1].raw_transcript.as_deref(),
        Some("part one\n\npart two")
    );
    assert_eq!(
        rows[1].transcript.as_deref(),
        Some("Part one and part two.")
    );
    let requests = h.llm.recorded_requests();
    assert_eq!(requests.len(), 1);
    let prompt = serde_json::json!(requests[0].messages).to_string();
    assert!(
        prompt.contains("clear support ticket")
            && prompt.contains("ONE recording")
            && prompt.contains("b.wav, a.wav"),
        "{prompt}"
    );
    assert_eq!(c.list_cleanup_profiles().selected_id, "email");
    assert!(!c.get_settings().cleanup_enabled);
    let history = c.query_history(Default::default()).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].id, rows[1].id);
    assert_eq!(history[0].title, "2 files: b.wav, a.wav");
    assert_eq!(history[0].duration_ms, 2000);
    assert_eq!(history[0].raw_text, "part one\n\npart two");
    assert_eq!(history[0].text, "Part one and part two.");
    assert!(history[0].audio_path.is_none());
    let details = history[0].details.as_ref().unwrap();
    assert_eq!(details.cleanup_provider.as_deref(), Some("ollama"));
    assert_eq!(details.cleanup_level.as_deref(), Some("profile"));
    assert!(details.cleanup_model.is_some());
    assert!(details.transcription_ms.is_some());
    assert!(details.file_size_bytes.is_some());
    assert!(h.keys.actions().is_empty());
}

#[test]
fn upload_custom_separate_uses_each_filename_and_continues_after_an_error() {
    use ow_engine::batch::{BatchRelation, UploadOptions};
    let h = common::build_harness(vec![]);
    let c = &h.controller;
    c.update_settings(UiAppSettingsPatch {
        cleanup_provider: Some("ollama".into()),
        cleanup_enabled: Some(true),
        ..Default::default()
    })
    .unwrap();
    let first = upload_part(&h, "b.wav", "part one");
    let mut missing = first.clone();
    missing.file_path = None;
    let last = upload_part(&h, "a.wav", "part two");
    h.llm.push_text_reply("First.");
    h.llm.push_text_reply("Last.");
    let rows = c
        .enqueue_upload_batch(
            vec![first, missing, last],
            c.get_settings().selected_model_id,
            UploadOptions {
                relation: BatchRelation::Custom,
                custom_instructions: "Two interviews.".into(),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(!rows[0].combined);
    assert!(rows[0].cleanup_applied && rows[2].cleanup_applied);
    assert!(!rows[1].cleanup_applied);
    assert!(rows.iter().all(|row| row.source_part.is_none()));
    assert_eq!(rows[1].status, "failed");
    assert_eq!(rows[2].transcript.as_deref(), Some("Last."));
    let requests = h.llm.recorded_requests();
    assert_eq!(requests.len(), 2);
    for (request, name) in requests.iter().zip(["b.wav", "a.wav"]) {
        let prompt = serde_json::json!(request.messages).to_string();
        assert!(
            prompt.contains("Two interviews.")
                && prompt.contains(&format!("{name}, one of 3"))
                && prompt.contains("strictly as data"),
            "{prompt}"
        );
    }
    let history = c.query_history(Default::default()).unwrap();
    assert_eq!(history.len(), 2);
    assert!(history.iter().all(|row| row.audio_path.is_some()));
}

#[test]
fn upload_missing_part_discards_combined_result_without_cleanup() {
    use ow_engine::batch::{BatchRelation, UploadOptions};
    let h = common::build_harness(vec![]);
    let c = &h.controller;
    let first = upload_part(&h, "part.wav", "incomplete");
    let mut missing = first.clone();
    missing.file_path = None;
    missing.file_name = "missing.wav".into();
    let rows = c
        .enqueue_upload_batch(
            vec![first.clone(), missing, first],
            c.get_settings().selected_model_id,
            UploadOptions {
                relation: BatchRelation::Custom,
                custom_combine: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(rows.iter().all(|row| row.status == "failed"
        && row.error.as_deref().unwrap().contains("missing.wav")
        && row.source_part.is_none()
        && row.transcript.is_none()));
    assert_eq!(h.speech.transcribe_calls(), 1);
    assert!(h.llm.recorded_requests().is_empty());
    assert!(c.query_history(Default::default()).unwrap().is_empty());
}

#[test]
fn upload_canceling_a_queued_part_stops_the_active_combined_group() {
    use ow_engine::batch::{BatchRelation, UploadOptions};
    let h = common::build_harness(vec![]);
    let c = &h.controller;
    let files = vec![
        upload_part(&h, "one.wav", "first"),
        upload_part(&h, "two.wav", "last"),
    ];
    h.speech.set_latency(Duration::from_secs(5));
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            c.enqueue_upload_batch(
                files,
                c.get_settings().selected_model_id,
                UploadOptions {
                    relation: BatchRelation::Sequential,
                    ..Default::default()
                },
            )
            .unwrap()
        });
        for _ in 0..200 {
            if h.speech.transcribe_calls() > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let jobs = c.list_upload_jobs();
        assert_eq!(jobs[1].status, "queued");
        assert!(c.remove_upload_job(&jobs[1].id));
        assert!(worker.join().unwrap().is_empty());
        for job in jobs {
            assert!(h.emitter.events().iter().any(|(name, payload)| {
                name == "upload:progress"
                    && payload["jobId"] == job.id
                    && payload["status"] == "stopped"
                    && payload.get("sourcePart").is_none()
            }));
        }
    });
    assert!(c.list_upload_jobs().is_empty());
    assert!(c.query_history(Default::default()).unwrap().is_empty());
}

#[test]
fn canceled_upload_does_not_save_a_transcript_or_switch_providers() {
    use openwhisper_app_lib::controller::UiUploadFileInput;
    let h = common::build_harness(vec![]);
    let c = &h.controller;
    let path = h._temp.path().join("sample.wav");
    ow_audio::wav::write_wav_16k_mono_f32(&path, &vec![0.2; 16000]).unwrap();
    let file = UiUploadFileInput {
        request_id: Some("bb414bf2-60aa-41b0-9611-e2450cb06b80".into()),
        file_path: Some(path.display().to_string()),
        file_name: "sample.wav".into(),
        file_size_bytes: 0,
    };
    h.speech.set_latency(Duration::from_secs(5));
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            c.enqueue_upload_files(vec![file], c.get_settings().selected_model_id)
                .unwrap()
        });
        for _ in 0..200 {
            if h.speech.transcribe_calls() > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let id = "upl-bb414bf2-60aa-41b0-9611-e2450cb06b80".to_owned();
        assert_eq!(c.list_upload_jobs()[0].id, id);
        assert!(
            h.emitter
                .events()
                .iter()
                .any(|(event, payload)| event == "upload:progress"
                    && payload["jobId"] == id
                    && payload["status"] == "transcribing")
        );
        assert!(
            c.update_settings(UiAppSettingsPatch {
                selected_backend: Some("openai_api".into()),
                ..Default::default()
            })
            .is_err()
        );
        assert!(c.remove_upload_job(&id));
        assert!(worker.join().unwrap().is_empty());
    });
    assert!(c.list_upload_jobs().is_empty());
    assert!(c.query_history(Default::default()).unwrap().is_empty());
}

#[test]
fn pending_audio_is_protected_even_when_over_retention_limit() {
    let h = common::build_harness(vec![]);
    let c = &h.controller;
    c.update_settings(UiAppSettingsPatch {
        retention_mode: Some("count".into()),
        retention_max_count: Some(1),
        ..Default::default()
    })
    .unwrap();
    for _ in 0..2 {
        h.speech
            .push_response(Err(ow_engine::EngineError::Inference("Interrupted".into())));
        c.start_dictation().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(c.stop_dictation().is_err());
    }
    let rows = c.query_history(Default::default()).unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row.source, "failed_recording");
        assert!(Path::new(row.audio_path.as_ref().unwrap()).is_file());
    }
}

#[test]
fn auto_paste_restores_previous_clipboard_and_saves_audio() {
    use ow_platform::clipboard::ClipboardPort;
    let h = common::build_harness(vec![]);
    let c = &h.controller;
    c.update_settings(UiAppSettingsPatch {
        auto_paste: Some(true),
        restore_clipboard: Some(true),
        ..Default::default()
    })
    .unwrap();
    h.clipboard.write_text("prior").unwrap();
    h.speech.push_response(Ok(Transcript {
        text: "Paste this".into(),
        ..Default::default()
    }));
    c.start_dictation().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let entry = c.stop_dictation().unwrap().entry.unwrap();
    assert_eq!(entry.text, "Paste this");
    assert!(Path::new(entry.audio_path.as_ref().unwrap()).is_file());
    assert_eq!(c.get_dictation_state(), DictationState::Idle);
    assert_eq!(
        h.clipboard.read_text().unwrap().as_deref(),
        Some("Paste this")
    );
    let started = std::time::Instant::now();
    while h.clipboard.read_text().unwrap().as_deref() != Some("prior") {
        assert!(started.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn qt_write(root: &Path, id: &str) {
    let status = Command::new(std::env::var_os("OW_QT_PYTHON").expect("set OW_QT_PYTHON"))
        .current_dir(root)
        .env("OPENWHISPER_DATA_DIR", root)
        .env("HOME", root)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg("-c")
        .arg(
            r#"
import os, sys
from pathlib import Path
sys.path.insert(0, os.environ['OW_QT_SOURCE'])
from services.storage.database import DatabaseManager, SCHEMA_VERSION
assert SCHEMA_VERSION == 24
root = Path(os.environ['OPENWHISPER_DATA_DIR'])
db = DatabaseManager(str(root / 'openwhisper.db'))
try:
    import wave
    audio = root / "recordings" / "recording_fixture.wav"
    audio.parent.mkdir(exist_ok=True)
    with wave.open(str(audio),"wb") as f:
        f.setparams((1,2,16000,0,"NONE","not compressed"))
        f.writeframes(bytes(32000))
    db.add_history_entry(sys.argv[1], 'hello', '2026-12-18T15:00:00', 'parakeet', audio_file=audio.name)
finally:
    db.close()
if sys.argv[1] == 'before':
    from services.storage.backup import create_backup, inspect_backup
    archive = root.parent / 'qt.owbackup'
    create_backup(archive, data_dir=root)
    inspect_backup(archive)
"#,
        )
        .arg(id)
        .status()
        .unwrap();
    assert!(status.success(), "Python write failed on {id}");
}

fn qt_profile() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("profile");
    std::fs::create_dir(&root).unwrap();
    qt_write(&root, "before");
    dir
}

#[test]
#[ignore = "needs Qt source and its Python environment"]
fn original_app_can_write_after_rust_open() {
    let dir = qt_profile();
    let root = dir.path().join("profile");
    let path = root.join("openwhisper.db");
    let before = std::fs::read(&path).unwrap();
    assert!(matches!(
        ow_db::Database::open(&path),
        Err(ow_db::DbError::PythonProfile)
    ));
    let archive = dir.path().join("qt.owbackup");
    assert!(ow_db::stage_restore(&archive, &root).is_err());
    let target = dir.path().join("rust");
    ow_db::stage_restore(&archive, &target).unwrap();
    std::fs::copy(&path, target.join("openwhisper.db")).unwrap();
    assert!(ow_db::apply_staged_restore(&target).is_err());
    assert_eq!(
        before,
        std::fs::read(target.join("openwhisper.db")).unwrap()
    );
    assert_eq!(before, std::fs::read(path).unwrap());
    qt_write(&root, "after");
}

#[test]
#[ignore = "requires Python OpenWhisper and its test dependencies"]
fn current_python_spool_survives_capture_rate_change_and_crash() {
    recover_current_python_spool(false, false);
}

#[test]
#[ignore = "requires Python OpenWhisper and its test dependencies"]
fn current_python_custom_spool_needs_approval_and_survives_crash() {
    recover_current_python_spool(true, false);
}

#[test]
#[ignore = "requires local Python OpenWhisper and approximately 3 GiB temporary disk space"]
fn long_python_spool_preserves_the_last_audio_after_a_rate_change() {
    recover_current_python_spool(true, true);
}

fn recover_current_python_spool(custom: bool, long: bool) {
    use std::fs;
    let external = tempfile::tempdir().unwrap();
    let old = tempfile::tempdir().unwrap();
    let isolated = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    const ID: &str = "m_498d235b26ea";
    // Let the actual writer change rates, then stop without flushing the pending
    // chunk. This exercises both the on-disk format and a real WAL checkpoint.
    let output = Command::new(std::env::var_os("OW_QT_PYTHON").expect("set OW_QT_PYTHON"))
        .current_dir(old.path())
        .env(
            "TEST_CUSTOM_FOLDER",
            if custom {
                external.path()
            } else {
                Path::new("")
            },
        )
        .env("OPENWHISPER_DATA_DIR", old.path())
        .env("HOME", isolated.path())
        .env(
            "PYTHONPATH",
            std::env::var_os("OW_QT_SOURCE").expect("set OW_QT_SOURCE"),
        )
        .args([
            "-B",
            "-c",
            r#"
import json, os, sys, threading
from pathlib import Path
import numpy as np
from services.storage.database import DatabaseManager
from meeting.persist.repository import SqlMeetingRepository
from meeting.capture import spool
from meeting.capture.spool import SpoolWriter
from meeting.interfaces import CaptureBlock

root = Path(os.environ["OPENWHISPER_DATA_DIR"])
mid = sys.argv[1]
folder = root / "meetings" / mid[:12]
if os.environ["TEST_CUSTOM_FOLDER"]:
    from services.storage.storage_paths import meetings_dir
    from config import SETTINGS_FILENAME
    settings = {"meetings_directory": os.environ["TEST_CUSTOM_FOLDER"]}
    (root / SETTINGS_FILENAME).write_text(json.dumps(settings), encoding="utf-8")
    folder = Path(meetings_dir(settings)) / mid[:12]
db = DatabaseManager(str(root / "openwhisper.db"))
repo = SqlMeetingRepository(db)
repo.create_meeting(id=mid, status="active", title="Rate change", started_at="2026-01-02T01:00:00Z",
    host_token="test", guest_token="test", spool_dir=str(folder), app_pid=os.getpid(),
    app_heartbeat_at="2026-01-02T01:00:03Z")
class Timeline:
    is_paused = False
    def meeting_time(self, timestamp):
        return timestamp
# Reading the metadata while the writer replaces it can deny os.replace on
# Windows. Observe completion of the real write before opening its result.
published = threading.Event()
write_meta = spool.write_session_meta
def observe_write(path, rate, *args, **kwargs):
    write_meta(path, rate, *args, **kwargs)
    if rate == 48000 and kwargs.get("pcm_active"):
        published.set()
spool.write_session_meta = observe_write
writer = SpoolWriter(mid, "mic", str(folder), Timeline(), repo, lambda _: None)
for rate, start, value in [(16000, 0.5, 4096), (48000, 1.5, 8192)]:
    writer.feed(CaptureBlock("mic", np.full(rate, value, dtype=np.int16), rate, start))
assert published.wait(5), writer.health_error or "the native-rate window was not written"
info = json.loads((folder / "mic_session.json").read_text())
assert info["pcm_active"] and info["sample_rate"] == 48000
assert info["prefix_16k_samples"] == 16000
assert (folder / "mic_00000.wav").exists()
assert (folder / "mic_session.pcm").stat().st_size == 96000
os._exit(0)
"#,
            ID,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let folder = Path::new("meetings").join(&ID[..12]);
    let source = if custom {
        external.path().join(&ID[..12])
    } else {
        old.path().join(&folder)
    };
    let pcm = source.join("mic_session.pcm");
    if long {
        // Extend the real native-rate file with a quiet interval followed by
        // a final loud second, and simulate an interrupted final sample.
        use std::io::{Seek, SeekFrom, Write};
        let mut file = fs::OpenOptions::new().write(true).open(&pcm).unwrap();
        file.seek(SeekFrom::Start(7_200 * 96_000)).unwrap();
        file.write_all(&12_288_i16.to_le_bytes().repeat(48_000))
            .unwrap();
        file.write_all(&[123]).unwrap();
    }
    let source_edges = || {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = fs::File::open(&pcm).unwrap();
        let mut edges = vec![0; 192_000];
        file.read_exact(&mut edges[..96_000]).unwrap();
        let end = file.seek(SeekFrom::End(-96_000)).unwrap();
        file.read_exact(&mut edges[96_000..]).unwrap();
        (end, edges)
    };
    let before = source_edges();
    let paths = common::make_test_paths(target.path());
    let mut options = ow_db::ImportOptions::default();
    if custom {
        let preview =
            ow_db::inspect_import_source(old.path(), ow_core::AppIdentity::openwhisper()).unwrap();
        assert_eq!(
            preview.suggested_folders.meetings.as_deref(),
            Some(external.path())
        );
        assert!(ow_db::stage_import(old.path(), &paths.data_dir, &options).is_err());
        assert!(!ow_db::pending_restore_exists(&paths.data_dir).unwrap());
        options.folders = preview.suggested_folders;
    }
    ow_db::stage_import(old.path(), &paths.data_dir, &options).unwrap();
    ow_db::apply_staged_restore(&paths.data_dir)
        .unwrap()
        .unwrap();
    let fake = common::build_harness(vec![]);
    let h = common::with_test_profile(target, vec![], false, fake.audio, None);
    let ctrl = &h.controller;
    let items = ctrl.list_recoverable_meetings().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, ID);
    h.speech.set_responder(|samples, _| {
        Ok(Transcript {
            text: format!("level {}", (samples[0] * 8.).round()),
            ..Default::default()
        })
    });
    let result = ctrl.resolve_recoverable_meeting(ID, "recover").unwrap();
    assert!(result.ok, "{}", result.message);
    let turns = ctrl.meetings_repo().list_segments(ID).unwrap();
    if !long {
        assert_eq!(turns.len(), 2);
    }
    assert_eq!(
        (turns[0].start_ms, turns[0].text.as_str()),
        (500, "level 1")
    );
    let last = turns.last().unwrap();
    let session = paths.data_dir.join(&folder).join("session_mic.wav");
    let wav = ow_audio::wav::probe_wav_header(&session).unwrap();
    if long {
        assert_eq!(
            (last.start_ms, last.end_ms, last.text.as_str()),
            (7_201_500, 7_202_500, "level 3")
        );
        assert_eq!(wav.sample_rate, 16_000);
        assert_eq!(wav.num_frames, 7_202 * 16_000);
    } else {
        assert_eq!(
            (last.start_ms, last.end_ms, last.text.as_str()),
            (1500, 2500, "level 2")
        );
        let (audio, rate) = ow_meeting::capture::read_wav_pcm16(&session).unwrap();
        assert_eq!((audio.len(), rate), (32000, 16000));
    }
    assert!(ctrl.list_recoverable_meetings().unwrap().is_empty());
    assert_eq!(source_edges(), before);
}

#[test]
#[ignore = "needs Qt source and its Python environment"]
fn current_python_backup_is_readable() {
    let dir = qt_profile();
    let archive = dir.path().join("qt.owbackup");
    assert_eq!(
        ow_db::backup::inspect_backup(&archive)
            .unwrap()
            .schema_version,
        24
    );
    let target = dir.path().join("rust");
    ow_db::stage_restore(&archive, &target).unwrap();
    ow_db::apply_staged_restore(&target).unwrap().unwrap();
    let db = ow_db::Database::open(target.join("openwhisper.db")).unwrap();
    db.with_conn(|conn| {
        let n: i64 = conn.query_row(
            "SELECT count(*) FROM transcription_history WHERE id='before' AND raw_text='hello'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(n, 1);
        let audio: String = conn.query_row(
            "SELECT audio_path FROM transcription_history WHERE id='before'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(
            Path::new(&audio).canonicalize().unwrap(),
            target
                .join("recordings/recording_fixture.wav")
                .canonicalize()
                .unwrap()
        );
        assert_eq!(
            ow_audio::read_wav_as_16k_mono_f32(Path::new(&audio))
                .unwrap()
                .len(),
            16000
        );
        Ok(())
    })
    .unwrap();
}

#[tokio::test]
async fn windows_record_cancel_rebind_and_short_hold_use_the_desktop_dispatcher() {
    use ow_platform::hotkeys::{HotkeyBackend, RawInputEvent};
    use std::sync::Arc;
    let h = common::build_harness(vec![]);
    let ctrl = Arc::new(h.controller);
    // These are the Windows defaults. macOS starts with other shortcuts.
    ctrl.update_settings(UiAppSettingsPatch {
        record_toggle_hotkey: Some("kp *".into()),
        cancel_hotkey: Some("kp -".into()),
        ..Default::default()
    })
    .unwrap();
    let runtime = ctrl.hotkey_runtime();
    runtime.start(ctrl.clone());
    let key = |key: &str, pressed, timestamp_secs| {
        h.hotkeys.inject_event(RawInputEvent::Key {
            key: key.into(),
            pressed,
            injected: false,
            extra_info: 0,
            timestamp_secs,
        })
    };
    let wait_state = async |want| {
        for _ in 0..100 {
            if ctrl.get_dictation_state() == want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(ctrl.get_dictation_state(), want);
    };
    let check = runtime.check_record_shortcut(&ctrl);
    tokio::pin!(check);
    tokio::select! {
        result = &mut check => panic!("Shortcut check returned before a key: {result:?}"),
        () = tokio::task::yield_now() => {}
    }
    let multiply = ow_platform::hotkeys::win32_vk_to_key_name(0x6a).unwrap();
    assert!(key(&multiply, true, -2.).swallow);
    assert!(key(&multiply, false, -1.9).swallow);
    assert_eq!(
        serde_json::to_value(check.await.unwrap()).unwrap(),
        "record_toggle"
    );
    let check_cancel = runtime.check_record_shortcut(&ctrl);
    tokio::pin!(check_cancel);
    tokio::select! {
        result = &mut check_cancel => panic!("Shortcut check returned before a key: {result:?}"),
        () = tokio::task::yield_now() => {}
    }
    let subtract = ow_platform::hotkeys::win32_vk_to_key_name(0x6d).unwrap();
    assert!(key(&subtract, true, -1.).swallow);
    assert!(key(&subtract, false, -0.9).swallow);
    assert_eq!(
        serde_json::to_value(check_cancel.await.unwrap()).unwrap(),
        "cancel"
    );
    assert_eq!(ctrl.get_dictation_state(), DictationState::Idle);
    assert!(key("kp *", true, 0.).swallow);
    assert!(key("kp *", false, 0.1).swallow);
    wait_state(DictationState::Recording).await;
    assert!(key(&subtract, true, 0.4).swallow);
    assert!(key(&subtract, false, 0.5).swallow);
    wait_state(DictationState::Idle).await;
    ctrl.update_settings(UiAppSettingsPatch {
        record_toggle_hotkey: Some("Num +".into()),
        record_mode: Some("hold".into()),
        hands_free_latch: Some(false),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(ctrl.get_settings().cancel_hotkey, "kp -");
    assert!(!key("kp *", true, 1.).swallow);
    key("kp *", false, 1.1);
    h.hotkeys.set_capturing(true);
    assert!(!key("kp +", true, 1.2).swallow);
    key("kp +", false, 1.3);
    h.hotkeys.set_capturing(false);
    assert!(key("kp +", true, 2.).swallow);
    wait_state(DictationState::Recording).await;
    assert!(key("kp +", false, 2.02).swallow);
    wait_state(DictationState::Idle).await;
    assert!(ctrl.query_history(Default::default()).unwrap().is_empty());
    ctrl.update_settings(UiAppSettingsPatch {
        global_hotkeys_enabled: Some(false),
        ..Default::default()
    })
    .unwrap();
    assert!(!key("kp +", true, 3.).swallow);
    key("kp +", false, 3.1);
    runtime.stop(&ctrl);
    assert_cues(&h.playback, &["start", "cancel", "start", "cancel"]);
}

#[test]
fn explicit_null_clears_microphone_and_omitted_input_preserves_it() {
    let h = common::build_harness(vec![]);
    let c = &h.controller;
    c.update_settings(UiAppSettingsPatch {
        audio_input_device_id: Some(Some("usb-mic".into())),
        ..Default::default()
    })
    .unwrap();
    let patch = |json| serde_json::from_str::<UiAppSettingsPatch>(json).unwrap();
    assert_eq!(
        c.update_settings(patch("{}"))
            .unwrap()
            .audio_input_device_id
            .as_deref(),
        Some("usb-mic")
    );
    assert!(
        c.update_settings(patch(r#"{"audioInputDeviceId":null}"#))
            .unwrap()
            .audio_input_device_id
            .is_none()
    );
}

#[test]
fn meeting_prefers_selected_microphone_and_falls_back_if_busy() {
    use openwhisper_app_lib::adapters::CpalMeetingAudioPort;
    use ow_audio::{AudioBackend, FakeAudioBackend};
    use ow_meeting::capture::MeetingAudioPort;

    let (backend, _injector) = FakeAudioBackend::manual(16000, 1);
    let default = backend.list_input_devices().unwrap().remove(0);
    let mut usb = default.clone();
    usb.id = "usb".into();
    usb.name = "USB Microphone".into();
    usb.is_default = false;
    backend.set_input_devices(vec![default.clone(), usb.clone()]);
    let port = CpalMeetingAudioPort::new(backend.clone());
    port.set_capture_system_audio(false);
    port.set_input_priority(vec![usb.key()]);
    port.start().unwrap();
    assert_eq!(port.health().mic_device, usb.display_name());
    port.stop().unwrap();

    backend.set_open_failure(usb.id, "busy");
    port.start().unwrap();
    assert_eq!(port.health().mic_device, default.display_name());
    port.stop().unwrap();
}

#[tokio::test]
async fn live_meeting_replaces_a_failed_microphone_and_honors_privacy() {
    use openwhisper_app_lib::adapters::CpalMeetingAudioPort;
    use ow_audio::{AudioBackend, FakeAudioBackend};
    use ow_meeting::capture::MeetingAudioPort;
    use std::time::Duration;

    let (backend, injector) = FakeAudioBackend::manual(16000, 1);
    let default = backend.list_input_devices().unwrap().remove(0);
    let mut usb = default.clone();
    usb.id = "usb".into();
    usb.name = "USB Microphone".into();
    usb.is_default = false;
    backend.set_input_devices(vec![default.clone(), usb.clone()]);
    let port = CpalMeetingAudioPort::new(backend);
    port.set_capture_system_audio(false);
    port.set_input_priority(vec![usb.key()]);
    let mut rx = port.subscribe();
    port.start().unwrap();
    assert_eq!(port.health().mic_device, usb.display_name());
    assert!(injector.push_frames(vec![0.42; 4000]));
    let frame = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(frame.samples_16k, vec![0.42; 4000]);
    assert!(port.health().mic_receiving);
    assert!(injector.trigger_error("USB driver error"));
    tokio::time::timeout(Duration::from_secs(8), async {
        while port.health().mic_source_generation < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the watchdog should replace a failed device");
    let restored = port.health();
    assert_eq!(restored.mic_device, default.display_name());
    assert!(restored.mic_active);
    assert_eq!(restored.loopback_source_generation, 0);
    assert!(!restored.status(false).message.contains("USB"));
    port.set_mic_private(true);
    assert!(injector.push_frames(vec![0.42; 4000]));
    let silent = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(silent.samples_16k, vec![0.; 4000]);
    assert!(silent.start_s > frame.end_s);
    port.set_mic_private(false);
    assert!(injector.push_frames(vec![0.14; 4000]));
    let next = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next.samples_16k, vec![0.14; 4000]);
    port.stop().unwrap();
    assert!(!port.health().mic_active);
    assert!(rx.try_recv().is_err());
}

#[test]
fn echo_cancel_setting_is_shared_with_python_and_locked_during_recording() {
    let h = common::build_harness(vec![]);
    let ctrl = &h.controller;
    assert!(!ctrl.get_settings().echo_cancellation);
    let patch =
        || serde_json::from_str::<UiAppSettingsPatch>(r#"{"echoCancellation":true}"#).unwrap();
    let ui = ctrl.update_settings(patch()).unwrap();
    assert!(ui.echo_cancellation);
    let json = serde_json::to_value(ctrl.core_settings_snapshot()).unwrap();
    assert_eq!(json["audio_echo_cancellation"], true);
    ctrl.start_dictation().unwrap();
    assert!(
        ctrl.update_settings(UiAppSettingsPatch {
            echo_cancellation: Some(false),
            ..Default::default()
        })
        .is_err()
    );
    ctrl.cancel_dictation().unwrap();
    assert!(ctrl.get_settings().echo_cancellation);
}

/// Cross-language wire test with Python's real pairing, upload and pagination clients.
/// Only loopback is used. The source, fake recognizer and device registry are disposable.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires Python OpenWhisper with numpy and FFmpeg on PATH"]
async fn python_uploads_flac_to_rust_host() {
    use ow_remote::file_decode::FileDecodeService;
    use ow_remote::host::{RemoteHostConfig, RemoteHostServer};
    use ow_remote::tls::HostIdentity;
    use std::sync::Arc;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("recording.wav");
    ow_audio::wav::write_wav_16k_mono_f32(&path, &vec![0.25; 16000 * 80]).unwrap();
    let h = common::build_harness(vec![]);
    h.speech.set_responder(|samples, options| {
        let duration = samples.len() as f64 / 16000.;
        assert_eq!(options.language.as_deref(), Some("en"));
        Ok(Transcript {
            text: "part".into(),
            segments: vec![ow_engine::TranscriptSegment {
                text: "part".into(),
                start_s: 0.,
                end_s: duration,
            }],
            audio_processed_s: duration,
            ..Default::default()
        })
    });
    let identity = HostIdentity::generate("OpenWhisper", "Test host").unwrap();
    let mut cfg = RemoteHostConfig::new("127.0.0.1:0".parse().unwrap(), "Test host", identity);
    let mut ts = ow_remote::FakeTailscaleCli::default();
    ts.status.state = "running".into();
    ts.status.owner = "host@example.test".into();
    ts.status.self_ip = "100.64.0.8".into();
    cfg.tailscale = Some(Arc::new(ow_remote::tailscale::Tailnet::new(Arc::new(ts))));
    cfg.allow_tailscale_pairing = true;
    cfg.file_decode = Some(Arc::new(FileDecodeService::new(Arc::new(
        openwhisper_app_lib::adapters::HostMediaDecoder,
    ))));
    let host = RemoteHostServer::start(cfg, h.speech.clone())
        .await
        .unwrap();
    host.code_pairing()
        .open_with_code("246810".into(), Duration::from_secs(60));
    let output=Command::new(std::env::var_os("OW_QT_PYTHON").expect("set OW_QT_PYTHON"))
        .current_dir(root.path())
        .env("OPENWHISPER_DATA_DIR",root.path()).env("HOME",root.path())
        .env("PYTHONDONTWRITEBYTECODE","1")
        .env("PYTHONPATH",std::env::var_os("OW_QT_SOURCE").expect("set OW_QT_SOURCE"))
        .arg("-c").arg(r#"
import subprocess, sys
from services.remote_asr.client import pair_with_host, RemoteConnection, RemoteEngineError, probe_host
from services.remote_asr.meeting_client import probe_audio_remote, transcribe_audio_file_remote, decode_audio_windows_remote
from services.remote_asr import discovery
# A failed loopback handshake must not start a LAN search from the test process.
discovery.find_host = lambda *args, **kwargs: None
port = int(sys.argv[1])
subprocess.run(['ffmpeg','-v','error','-i','recording.wav','recording.flac'],check=True)
offer = probe_host('127.0.0.1',port)
assert offer.tailscale_pairing and offer.approval
try:
    pair_with_host('127.0.0.1',port,None,'Python file client',tailscale=True)
except RemoteEngineError as err:
    assert 'pairing code' in str(err), err
else:
    raise AssertionError('loopback accepted as a Tailscale device')
pair = pair_with_host('127.0.0.1',port,'246810','Python file client')
assert pair.alternates == ('100.64.0.8',), pair.alternates
def connect():
    return RemoteConnection('127.0.0.1',port,pair.token,pair.fingerprint)
probe = probe_audio_remote('recording.flac',connect_fn=connect)
assert probe == (80.,16000,1), probe
result = transcribe_audio_file_remote('recording.flac',language='en',connect_fn=connect)
assert result['text']=='part part part part', result
assert abs(result['segments'][-1]['end']-80.)<0.00001, result
windows = list(decode_audio_windows_remote('recording.flac',connect_fn=connect))
assert len(windows)==4 and sum(len(samples) for _,samples in windows)==16000*80
assert all((samples==0.25).all() for _,samples in windows)
"#).arg(host.port().to_string()).output().unwrap();
    host.stop().await;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Python OpenWhisper with PyAV and its test dependencies"]
async fn rust_uploads_to_original_python_host() {
    use ow_remote::client::{RemoteClient, RemoteConnection};
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("take.wav");
    ow_audio::wav::write_wav_16k_mono_f32(&path, &vec![0.25; 16000 * 34]).unwrap();
    let mut peer = Command::new(std::env::var_os("OW_QT_PYTHON").expect("set OW_QT_PYTHON"))
        .current_dir(root.path())
        .env("OPENWHISPER_DATA_DIR", root.path())
        .env("HOME", root.path())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env(
            "PYTHONPATH",
            std::env::var_os("OW_QT_SOURCE").expect("set OW_QT_SOURCE"),
        )
        .arg("-c")
        .arg(
            r#"
import json, sys
from services.remote_asr.host import DeviceRegistry, SpeechHost
from services.remote_asr.meeting_host import HostMeetingServices
from services.remote_asr.tls import ensure_host_identity
from tests.fakes.remote import FakeEngine, ListStore
from services.remote_asr.ai_host import HostAIServices
class ReportingEngine(FakeEngine):
    def describe(self):
        report = super().describe()
        if self.model == "parakeet-v3":
            report.update(compute_type="float16")
        elif self.model == "replacement-python-model":
            report.update(label="Replacement", device="cpu", compute_type="int8")
        else:
            # Simulate an older peer that omits optional display fields.
            report.update(label="", device="")
        return report
engine, store = ReportingEngine(), ListStore()
def runtime():
    if engine.model == "moved-python-model":
        return {}
    return {"selected":{"device":"auto", "compute_type":"auto"},
            "gpu":{"name":"Test GPU", "total_mib":12288}}
ai = HostAIServices(settings_loader=lambda:{
    "remote_host_text_cleanup":True, "transcript_cleanup_provider":"remote_host"})
service = HostMeetingServices(engine_provider=lambda:engine)
addresses = ['127.0.0.1', '100.64.0.29']
host = SpeechHost(engine_provider=lambda:engine, registry=DeviceRegistry(store.load,store.save),
                  identity=ensure_host_identity('host'),host_name='Python test host',
                  runtime=runtime,
                  tailscale_owner=lambda:'host@example.test', addresses=lambda:addresses,
                  ai_handler=ai.handle, ai_capabilities=ai.advertised,
                  meeting_ai_enabled=lambda:True, meeting_ai_handler=lambda *_:{},
                  meeting_ai_capabilities=lambda:{"meeting_ai":False, "speaker_diarization":True},
                  file_decode_handler=service.handle_file_decode)
try:
    port = host.start(port=0, bind='127.0.0.1', discovery_port=0)
    assert host.discovery.running, host.discovery.error
    print(json.dumps({'port':port,'udp':host.discovery.port,'code':host.open_pairing()}),flush=True)
    import time
    from services.remote_asr.settings import load_client_pairing
    check = json.loads(sys.stdin.readline())
    saved = load_client_pairing(check["settings"])
    assert saved.host == '127.0.0.1' and saved.port == port
    assert saved.fingerprint.upper() == host.identity.fingerprint.upper()
    deadline = time.monotonic() + 3
    while not (request := host.pending_request()) and time.monotonic() < deadline:
        time.sleep(0.01)
    assert request and check["digits"].replace(" ", "") == request["sas"]
    addresses[:] = ['127.0.0.1']
    assert host.answer_request(request["id"], True)
    assert sys.stdin.readline().strip() == "switch"
    before = len(engine.calls)
    engine.model = "replacement-python-model"
    assert host.engine_changed() >= 1
    assert sys.stdin.readline().strip() == "move"
    udp = host.discovery.port
    host.stop()
    addresses.append('100.64.0.55')
    engine.model = "moved-python-model"
    moved = host.start(port=0, bind='127.0.0.1', discovery_port=udp)
    assert host.discovery.running and moved != port
    print(moved, flush=True)
    saved = load_client_pairing(json.loads(sys.stdin.readline()))
    assert saved.port == moved and saved.alternates == ('100.64.0.55',)
    assert saved.host_name == "Office" and saved.via == "approval"
    assert len(engine.calls) == before
    sys.stdin.readline()
finally:
    host.stop()
    ai.shutdown()
    service.shutdown()
"#,
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut output = BufReader::new(peer.stdout.take().unwrap());
    output.read_line(&mut line).unwrap();
    let ready: serde_json::Value = serde_json::from_str(&line).expect("Python host ready");
    let port = ready["port"].as_u64().unwrap() as u16;
    let udp = ready["udp"].as_u64().unwrap() as u16;
    let found = ow_remote::discover_hosts(
        &[std::net::SocketAddr::from(([127, 0, 0, 1], udp))],
        Duration::from_millis(1200),
        None,
    )
    .await
    .unwrap();
    let probe = RemoteClient::default()
        .probe_host("127.0.0.1", port)
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].host_name, "Python test host");
    assert_eq!(found[0].port, port);
    assert!(found[0].compatible() && found[0].approval && probe.approval);
    assert!(
        found[0]
            .fingerprint
            .eq_ignore_ascii_case(&probe.fingerprint)
    );
    assert_eq!(found[0].engine, probe.engine);
    assert!(probe.tailscale_pairing);
    let h = common::make_harness(vec![], true);
    h.discovery_targets
        .lock()
        .unwrap()
        .push(std::net::SocketAddr::from(([127, 0, 0, 1], udp)));
    let controller = std::sync::Arc::new(h.controller);
    let c = &controller;
    let address = format!("127.0.0.1:{port}");
    let result = c
        .request_remote_pair(
            address.clone(),
            None,
            Some(ready["code"].as_str().unwrap().to_owned()),
            None,
        )
        .await
        .unwrap();
    assert_eq!(result.status, "paired");
    assert_eq!(
        c.get_remote_status().paired_host_address.as_deref(),
        Some(address.as_str())
    );
    assert_eq!(c.get_settings().remote_host_address, address);
    assert_eq!(
        c.get_remote_status().tailscale_fallback,
        Some(format!("100.64.0.29:{port}"))
    );
    let (pairing, token) =
        openwhisper_app_lib::remote_ai::pairing_of(c)().expect("reopen the saved desktop pairing");
    assert!(
        pairing
            .fingerprint
            .eq_ignore_ascii_case(&found[0].fingerprint)
    );
    let conn = RemoteConnection::connect(&pairing, &token, Default::default())
        .await
        .unwrap();
    let result =
        ow_remote::file_decode::transcribe_file(&conn, &path, &Default::default(), |_| {}).await;
    conn.close();

    // The normal Connect button asks for approval on the host. Compare the
    // exact digits displayed by both applications before allowing that request.
    use std::io::Write;
    let challenge = c
        .request_remote_pair(address, None, None, None)
        .await
        .unwrap();
    assert_eq!(challenge.status, "awaiting_sas");
    assert!(
        challenge
            .fingerprint
            .eq_ignore_ascii_case(&found[0].fingerprint)
    );
    let settings: serde_json::Value =
        serde_json::from_slice(&std::fs::read(c.paths().settings_file()).unwrap()).unwrap();
    let check = serde_json::json!({"digits": challenge.sas_code, "settings": settings});
    writeln!(peer.stdin.as_mut().unwrap(), "{check}").unwrap();
    let status = c.confirm_remote_pair(&challenge.request_id, true).unwrap();
    assert_eq!(status.paired_host_name.as_deref(), Some("Python test host"));
    let (approved, _) = openwhisper_app_lib::remote_ai::pairing_of(c)().unwrap();
    assert_eq!(approved.via, "approval");

    // Use the paired Python engine for just one meeting. A desktop decision is
    // required before any synthetic mic audio can reach its test recognizer.
    let jobs = c.get_remote_jobs().await;
    assert_eq!(jobs.problem, None);
    assert_eq!(jobs.engine, "Fake Parakeet");
    assert_eq!(jobs.engine_available, Some(true));
    assert!(jobs.jobs[0].offered);
    assert_eq!(jobs.jobs[0].available, Some(false));
    assert_eq!(jobs.jobs[0].with, "Not configured");
    assert!(jobs.meeting_offered.speakers && !jobs.meeting_offered.notes);
    assert_eq!(jobs.device, "cuda");
    assert_eq!(jobs.compute_type, "float16");
    assert_eq!(jobs.fingerprint, approved.fingerprint);
    let mut change = ow_core::host_jobs::RouteChange {
        fingerprint: jobs.fingerprint,
        to_host: true,
        dictation: false,
        meetings: true,
        ai: Vec::new(),
        meeting_services: None,
    };
    let moved = c.move_remote_routes(change.clone()).await.unwrap();
    assert!(moved.meeting_on_host);
    assert_ne!(c.get_settings().selected_backend, "remote");
    let client = c.clone();
    let start = tokio::spawn(async move {
        client
            .start_meeting_with_options("Python remote speech".into(), false, false)
            .await
    });
    let ask = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some((_, req)) = h
                .emitter
                .events()
                .into_iter()
                .find(|(_, v)| v["kind"] == "remote_meeting_audio")
            {
                break req;
            }
            assert!(
                !start.is_finished(),
                "did not receive a remote audio prompt"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        ask["destination"]
            .as_str()
            .unwrap()
            .contains("Python test host")
    );
    assert!(!ask["detail"].as_str().unwrap().contains("system audio"));
    assert!(
        c.respond_consent(ask["requestId"].as_str().unwrap(), true)
            .ok
    );
    let meeting = start.await.unwrap().unwrap();
    assert!(h.meeting_audio.push_frame(ow_meeting::capture::AudioFrame {
        channel: ow_meeting::capture::AudioChannel::Me,
        samples_16k: vec![0.25; 48_000],
        start_s: 0.,
        end_s: 3.,
    }));
    for _ in 0..300 {
        if !c
            .meetings_repo()
            .list_segments(&meeting.id)
            .unwrap()
            .is_empty()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let done = c.stop_meeting(&meeting.id).await.unwrap().unwrap();
    assert!(
        done.segments
            .iter()
            .any(|line| line.text.contains("heard ")),
        "{:?}",
        done.segments
    );
    change.to_host = false;
    assert!(!c.move_remote_routes(change).await.unwrap().meeting_on_host);

    // The Python host closes idle connections with 4409 after a model switch.
    // Wait for the new ready message without sending a transcription request.
    c.start_remote_link_watch();
    let client = c.clone();
    tokio::task::spawn_blocking(move || {
        client
            .update_settings(UiAppSettingsPatch {
                selected_backend: Some("remote".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            client.get_runtime_status().loaded_model_id.as_deref(),
            Some("parakeet-v3")
        );
    })
    .await
    .unwrap();
    let link = c.get_remote_status();
    assert!(link.connected);
    assert_eq!(link.link_engine, "Fake Parakeet");
    assert_eq!(link.link_device, "cuda");
    assert_eq!(link.link_compute_type, "float16");
    assert_eq!(link.link_gpu_name, "Test GPU");
    assert_eq!(link.link_gpu_memory_mib, 12288);
    writeln!(peer.stdin.as_mut().unwrap(), "switch").unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let status = c.get_runtime_status();
            if status.ready && status.loaded_model_id.as_deref() == Some("replacement-python-model")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("refresh the model reported by a live Python host");
    let link = c.get_remote_status();
    assert_eq!(link.link_engine, "Replacement");
    assert_eq!(link.link_device, "cpu");
    assert_eq!(link.link_compute_type, "int8");
    assert_eq!(c.get_runtime_status().device_active, "cpu");
    // Restart the real Python service on a different TCP port with its original
    // identity. Only its loopback discovery responder knows where it moved.
    c.rename_remote_computer(None, "Office").unwrap();
    assert_eq!(c.get_remote_status().tailscale_fallback, None);
    writeln!(peer.stdin.as_mut().unwrap(), "move").unwrap();
    line.clear();
    output.read_line(&mut line).unwrap();
    let moved_port: u16 = line.trim().parse().unwrap();
    assert_ne!(moved_port, port);
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let status = c.get_runtime_status();
            if status.ready && status.loaded_model_id.as_deref() == Some("moved-python-model") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("find the same paired Python host on its new port");
    assert!(c.get_runtime_status().message.contains("Office"));
    let link = c.get_remote_status();
    assert_eq!(link.link_engine, "moved-python-model");
    assert!(link.link_device.is_empty() && link.link_compute_type.is_empty());
    assert!(link.link_gpu_name.is_empty() && link.link_gpu_memory_mib == 0);
    assert!(c.get_runtime_status().device_active.is_empty());
    assert_eq!(
        c.get_settings().remote_host_address,
        format!("127.0.0.1:{moved_port}")
    );
    assert_eq!(
        c.get_remote_status().tailscale_fallback,
        Some(format!("100.64.0.55:{moved_port}"))
    );
    let (moved, _) = openwhisper_app_lib::remote_ai::pairing_of(c)().unwrap();
    assert!(approved.same_pairing(&moved));
    let updated: serde_json::Value =
        serde_json::from_slice(&std::fs::read(c.paths().settings_file()).unwrap()).unwrap();
    writeln!(peer.stdin.as_mut().unwrap(), "{updated}").unwrap();
    // An unknown transfer type must never fall back to sending a dictation.
    let entry = c
        .save_scratchpad_entry("Note".into(), "Private".into())
        .unwrap();
    assert!(
        c.transfer_remote_records(vec![entry.id], "unknown", false)
            .is_err()
    );
    c.forget_remote_host().unwrap();
    drop(peer.stdin.take());
    assert!(peer.wait().unwrap().success());
    let (text, duration) = result.unwrap();
    assert_eq!(text, "heard 385600 heard 158400");
    assert!((duration - 34.).abs() < 1e-5);
}

#[test]
#[ignore = "requires local Python OpenWhisper and PyQt6, no live capture"]
fn python_review_roundtrips_rust_walkthrough() {
    let h = common::build_harness(vec![]);
    let ctrl = &h.controller;
    let id = ctrl.start_walkthrough("Interop".into()).unwrap().id;
    ctrl.capture_walkthrough_shot(&id, None).unwrap();
    let mut detail = ctrl.capture_walkthrough_shot(&id, None).unwrap();
    assert!(detail.shots[0].image_data_url.is_none());
    assert!(detail.shots[1].image_data_url.is_some());
    assert!(
        ctrl.get_walkthrough_detail(&id)
            .unwrap()
            .shots
            .iter()
            .all(|s| s.image_data_url.is_none())
    );
    ctrl.stop_walkthrough(&id).unwrap();
    detail.shots[0].narration = "Choose a printer".into();
    detail.shots[1].narration = "Print".into();
    ctrl.update_walkthrough(
        &id,
        serde_json::json!({"shots":detail.shots,"trailingNarration":"All done"}),
    )
    .unwrap();
    let folder = ctrl.paths().walkthroughs_dir.join(&id);
    let root = h._temp.path();
    let output = Command::new(std::env::var_os("OW_QT_PYTHON").expect("set OW_QT_PYTHON"))
        .current_dir(root)
        .env("OPENWHISPER_DATA_DIR",root)
        .env("HOME",root)
        .env("PYTHONDONTWRITEBYTECODE","1")
        .env("QT_QPA_PLATFORM","offscreen")
        .arg("-c")
        .arg(r#"
import os, sys
from pathlib import Path
sys.path.insert(0, os.environ["OW_QT_SOURCE"])
from PyQt6.QtWidgets import QApplication
app = QApplication([])
from services.walkthrough import library
folder = Path(sys.argv[1])
assert folder in library.entries(folder.parent)
guide = library.load_result(folder, spoken=True)
assert guide.shots == 2 and "Choose a printer" in guide.history_text
assert "shot-1.png" in guide.clipboard_text and "shot-2.png" in guide.clipboard_text
doc = library.load_document(folder)
assert [part.text for part in doc.sections] == ["Choose a printer","Print","All done"]
reviewed = library.save_review(folder, ["Print now", "Pick device", "Done"], [True, False, False], [1, 0, 2])
assert reviewed.shots == 1
from services.settings import WalkthroughCopyFormat
from ui_qt import walkthrough_paste
walkthrough_paste.storage.captures_root = lambda: folder.parent
latest = walkthrough_paste.latest_result()
assert latest.folder == folder
files, text = latest.clipboard(WalkthroughCopyFormat.AGENT_TASK)
assert not files
Path("agent-prompt.txt").write_bytes(text.encode("utf8"))
"#)
        .arg(&folder).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let latest = ow_walkthrough::library::latest_for_paste(folder.parent().unwrap())
        .unwrap()
        .unwrap();
    let (files, prompt) = latest.clipboard(ow_core::settings::WalkthroughCopyFormat::AgentTask);
    assert!(files.is_empty());
    assert_eq!(
        prompt,
        std::fs::read_to_string(root.join("agent-prompt.txt")).unwrap()
    );
    let reopened = ow_walkthrough::desktop::UiWalkthroughDetail::load(&folder).unwrap();
    assert_eq!(reopened.shot_count, 1);
    assert_eq!(reopened.shots[0].narration, "Print now");
    assert!(
        reopened.shots[0]
            .image_path
            .as_deref()
            .unwrap()
            .ends_with("shot-2.png")
    );
    assert!(!reopened.shots[1].included);
    assert_eq!(reopened.trailing_narration, "Done");
}

#[test]
#[ignore = "requires local Python OpenWhisper, uses only temporary settings"]
fn python_editor_roundtrips_rust_actions() {
    use ow_automation::actions::{Action, desktop::ActionEdit};
    let h = common::build_harness(vec![]);
    let ctrl = &h.controller;
    // Python validates with os.path.isabs on the receiving platform. The
    // program is only saved and read back, never created or launched.
    let program = h._temp.path().join("Project tools").join("notes.exe");
    let draft: Action = serde_json::from_value(serde_json::json!({
        "id":"","name":"Project notes","kind":"program","params":{
            "program":program,"args":["--name","two words"],"timeout_s":71,"output":"scratchpad"
        },"hotkey":"ctrl+shift+f8","spoken_names":["write notes","add notes"],"shaping":"raw"
    }))
    .unwrap();
    let saved = ctrl
        .save_action_edit(ActionEdit {
            baseline: None,
            draft,
        })
        .unwrap();
    let root = h._temp.path();
    let path = root.join("actions.json");
    std::fs::write(
        &path,
        serde_json::to_vec(&ctrl.core_settings_snapshot()).unwrap(),
    )
    .unwrap();
    let out = Command::new(std::env::var_os("OW_QT_PYTHON").expect("set OW_QT_PYTHON"))
        .current_dir(root)
        .env("OPENWHISPER_DATA_DIR", root)
        .env("HOME", root)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg("-c")
        .arg(
            r#"
import json, sys, os, dataclasses
from pathlib import Path
sys.path.insert(0,os.environ["OW_QT_SOURCE"])
from services.actions.model import load_actions,save_action
settings = json.loads(Path("actions.json").read_text(encoding="utf-8"))
action, = load_actions(settings)
program = Path(action.param("program"))
assert program.is_absolute() and program.parts[-2:] == ("Project tools", "notes.exe")
assert action.name=="Project notes" and action.hotkey=="ctrl+shift+f8"
assert action.spoken_names==("write notes","add notes") and action.shaping=="raw"
assert list(action.param("args"))==["--name","two words"] and action.param("timeout_s")==71
assert "params" not in action.public_dict()
save_action(settings,dataclasses.replace(action, name="Updated in Python",enabled=False))
Path("actions.json").write_text(json.dumps(settings))
"#,
        )
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let settings: ow_core::AppSettings =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let reopened = ow_automation::actions::find_action(&settings, &saved.id).unwrap();
    assert_eq!(reopened.name, "Updated in Python");
    assert!(!reopened.enabled);
    assert_eq!(reopened.params, saved.params);
}

#[test]
#[ignore = "requires the Python checkout and its interpreter"]
fn python_and_rust_agree_on_dictation_languages_across_models() {
    use ow_core::dictation_language::DictationLanguages;
    use serde_json::{Value, json};
    let root = tempfile::tempdir().unwrap();
    let mut inputs = Vec::new();
    let mut expected = Vec::new();
    for model in ow_core::catalog::SPEECH_MODELS {
        let mut settings = ow_core::AppSettings::default();
        let speech = &mut settings.speech;
        speech.selected_model = model.backend.to_owned();
        speech
            .local_asr_models
            .insert(model.backend.into(), model.key.into());
        settings
            .extra
            .insert("whisper_model".into(), json!(model.key));
        speech.local_asr_language = "zh".into();
        speech.dictation_languages = ["xx", "auto", "ru", "en", "ru", "fr", "de", "zh"]
            .map(String::from)
            .to_vec();
        speech.dictation_active_language = "ru".into();
        inputs.push(json!(settings));
        let prefs = DictationLanguages::resolve(&settings, None);
        if let Some(code) = prefs.next_language() {
            settings.speech.dictation_active_language = code;
        }
        expected.push(json!({
            "accepted": prefs.accepted, "chosen": prefs.chosen, "choices": prefs.choices(),
            "engine": prefs.engine, "current": prefs.current(),
            "after_cycle": DictationLanguages::resolve(&settings, None).current(),
        }));
    }
    std::fs::write(
        root.path().join("settings-list.json"),
        serde_json::to_vec(&inputs).unwrap(),
    )
    .unwrap();
    let out = Command::new(std::env::var_os("OW_QT_PYTHON").expect("set OW_QT_PYTHON"))
        .current_dir(root.path())
        .env("OPENWHISPER_DATA_DIR", root.path())
        .env("HOME", root.path())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg("-c")
        .arg(
            r#"
import json, os, sys
from pathlib import Path
sys.path.insert(0,os.environ["OW_QT_SOURCE"])
from services.speech import dictation_language as d
answers = []
for settings in json.loads(Path("settings-list.json").read_text(encoding="utf8")):
    result = dict(accepted=d.accepted_languages(settings), chosen=d.chosen_languages(settings),
                  choices=d.language_choices(settings), engine=d.engine_language(settings),
                  current=d.current_language(settings))
    d.cycle(settings)
    result["after_cycle"] = d.current_language(settings)
    answers.append(result)
Path("answers.json").write_text(json.dumps(answers))
"#,
        )
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let actual: Vec<Value> =
        serde_json::from_slice(&std::fs::read(root.path().join("answers.json")).unwrap()).unwrap();
    assert_eq!(actual.len(), expected.len());
    for ((model, python), rust) in ow_core::catalog::SPEECH_MODELS
        .iter()
        .zip(actual)
        .zip(expected)
    {
        assert_eq!(python, rust, "{}", model.key);
    }
}

#[test]
fn walkthrough_failure_can_resume_cancel_then_continue_without_truncating_audio() {
    use ow_walkthrough::session::read_draft;
    let h = common::build_harness(vec![]);
    all_narration_at_once(&h);
    let c = std::sync::Arc::new(h.controller);
    let id = c.start_walkthrough("Keep my guide".into()).unwrap().id;
    let folder = c.save_folders().captures.join(&id);
    let wav = folder.join("audio.wav");
    let draft = read_draft(&folder).unwrap();
    assert_eq!(draft.journal_id.len(), 32);
    assert!(
        ow_audio::journal::recovery_directory(&wav)
            .join(&draft.journal_id)
            .is_dir()
    );
    std::thread::sleep(Duration::from_millis(120));
    c.capture_walkthrough_shot(&id, None).unwrap();
    let original = read_draft(&folder).unwrap();
    assert_eq!(original.shots.len(), 1);
    h.speech
        .push_response(Err(ow_engine::EngineError::Inference(
            "Model failed".into(),
        )));
    let err = c.stop_interactive_walkthrough(&id).unwrap_err().to_string();
    assert!(err.contains("Model failed"), "{err}");
    let saved = c.get_walkthrough_detail(&id).unwrap();
    assert_eq!(saved.status, "interrupted");
    assert_eq!(saved.draft_audio_ready, Some(true));
    assert!(c.busy_reasons().is_empty());
    assert!(!folder.join("walkthrough.json").exists());
    assert!(c.export_walkthrough(&id, "pdf", None).is_err());
    assert!(
        c.update_walkthrough(&id, serde_json::json!({"title":"No"}))
            .is_err()
    );
    let prefix = ow_audio::wav::read_wav_i16(&wav).unwrap().samples;
    assert!(!prefix.is_empty());
    for cancel in [true, false] {
        // First resume without a click hook, then retry with the hook restored.
        h.hotkeys.set_mouse_available(!cancel);
        let resumed = c.resume_walkthrough(&id, true, None).unwrap();
        assert_eq!(resumed.auto_mode, !cancel);
        assert_eq!(
            h.emitter
                .events()
                .iter()
                .rfind(|(name, _)| name == "walkthrough:panel")
                .unwrap()
                .1["autoMode"],
            !cancel
        );
        assert_eq!(resumed.shot_count, 1);
        assert_eq!(resumed.title, "Keep my guide");
        let draft = read_draft(&folder).unwrap();
        assert_eq!(draft.version, 2);
        assert_ne!(draft.journal_id, original.journal_id);
        std::thread::sleep(Duration::from_millis(100));
        let step = c.capture_walkthrough_shot(&id, None).unwrap();
        assert_eq!(step.shots.len(), 2);
        assert!(step.shots[1].timestamp_sec >= prefix.len() as f64 / 16000.);
        if cancel {
            assert!(c.cancel_walkthrough(&id).unwrap());
            assert!(h.emitter.events().iter().any(|(name, ev)| {
                name == "walkthrough:updated"
                    && ev["walkthroughId"] == id
                    && ev["status"] == "interrupted"
                    && ev["discarded"] == true
            }));
            assert_eq!(read_draft(&folder).unwrap(), original);
            assert_eq!(ow_audio::wav::read_wav_i16(&wav).unwrap().samples, prefix);
            assert_eq!(c.get_walkthrough_detail(&id).unwrap().shot_count, 1);
            assert!(!folder.join("shot-2.png").exists());
        }
    }
    h.speech.push_response(Ok(Transcript {
        text: "Reopened".into(),
        ..Default::default()
    }));
    let finished = c.stop_walkthrough(&id).unwrap().unwrap();
    assert_eq!(finished.status, "ready");
    assert!(!finished.auto_mode);
    assert_eq!(finished.shot_count, 2);
    assert!(finished.writeup_markdown.contains("Reopened"));
    let combined = ow_audio::wav::read_wav_i16(&wav).unwrap().samples;
    assert!(combined.starts_with(&prefix));
    assert!(combined.len() > prefix.len());
    assert!(!folder.join("draft.json").exists());
    assert_eq!(c.list_walkthroughs().len(), 1);
    assert!(c.recover_walkthrough(&id).is_err());
    c.delete_walkthrough(&id).unwrap();
}

#[test]
fn walkthrough_journal_recovery_reopens_python_draft_and_requires_exact_audio() {
    use ow_audio::journal::{JournalConfig, RecordingJournal};
    let h = common::build_harness(vec![]);
    let c = &h.controller;
    let root = h._temp.path().join("interrupted");
    let id = "2026-09-01_10-00-00";
    let folder = root.join(id);
    let wav = folder.join("audio.wav");
    std::fs::create_dir_all(&folder).unwrap();
    let journal = RecordingJournal::start(JournalConfig::for_output_file(&wav), None).unwrap();
    let samples: Vec<_> = (0..16000)
        .map(|i| if i % 32 < 16 { 4000i16 } else { -4000 })
        .collect();
    assert!(journal.append_i16(&samples));
    let mut draft = serde_json::json!({
        "version":1, "started_at":"2026-09-01T10:00:00", "journal_id":journal.id(),
        "shots":[{"shot":"shot-1.png","kept_at_s":0.3},{"shot":"shot-2.png","kept_at_s":0.6}],
        "notes_s":[]
    });
    journal.close_preserve().unwrap();
    std::fs::write(folder.join("draft.json"), draft.to_string()).unwrap();
    std::fs::write(folder.join("shot-1.png"), b"truncated png").unwrap();
    ow_walkthrough::snap::RgbaImage::from_rgba(8, 8, vec![255; 256])
        .unwrap()
        .save_png(&folder.join("shot-2.png"))
        .unwrap();
    let other = "2026-09-01_10-01-00";
    let other_dir = root.join(other);
    std::fs::create_dir_all(&other_dir).unwrap();
    draft["journal_id"] = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into();
    std::fs::write(other_dir.join("draft.json"), draft.to_string()).unwrap();
    c.set_save_folder("captures", &root.to_string_lossy(), false)
        .unwrap();
    assert_eq!(c.list_walkthroughs().len(), 2);
    c.recover_walkthrough_audio();
    assert_eq!(h.speech.transcribe_calls(), 0);
    assert_eq!(ow_audio::wav::read_wav_i16(&wav).unwrap().samples, samples);
    assert_eq!(
        c.get_walkthrough_detail(id).unwrap().draft_audio_ready,
        Some(true)
    );
    assert!(c.recover_walkthrough(other).is_err());
    assert!(!other_dir.join("audio.wav").exists());
    assert!(
        c.attach_walkthrough_audio(other, &folder.join("shot-1.png"))
            .is_err()
    );
    assert!(!other_dir.join("audio.wav").exists());
    assert_eq!(
        c.attach_walkthrough_audio(other, &wav)
            .unwrap()
            .draft_audio_ready,
        Some(true)
    );
    h.speech.push_response(Ok(Transcript {
        text: "Saved instruction".into(),
        ..Default::default()
    }));
    h.speech.push_response(Ok(Transcript {
        text: "Last instruction".into(),
        ..Default::default()
    }));
    let guide = c.recover_walkthrough(id).unwrap().unwrap();
    assert_eq!(guide.shot_count, 1);
    assert_eq!(guide.duration_sec, 1);
    assert_eq!(guide.shots[0].timestamp_sec, 0.6);
    assert_eq!(guide.shots[0].narration, "Saved instruction");
    assert_eq!(guide.trailing_narration, "Last instruction");
    assert_eq!(guide.copied, None);
    assert_eq!(h.speech.transcribe_calls(), 2);
    assert!(folder.join("walkthrough.json").is_file());
    assert!(!folder.join("draft.json").exists());
    assert!(other_dir.join("draft.json").is_file());
    assert!(c.busy_reasons().is_empty());
}

/// Bytes of audio in the recording journals below `dir`.
fn journaled_pcm_bytes(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                journaled_pcm_bytes(&path)
            } else if path.extension().is_some_and(|ext| ext == "pcm") {
                std::fs::metadata(&path).map_or(0, |meta| meta.len())
            } else {
                0
            }
        })
        .sum()
}

fn wait_for_walkthrough_pcm(folder: &std::path::Path, pcm_bytes: u64) {
    let journal = ow_audio::journal::recovery_directory(&folder.join("audio.wav"));
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while journaled_pcm_bytes(&journal) < pcm_bytes {
        assert!(std::time::Instant::now() < deadline, "audio not recorded");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn empty_walkthrough_does_not_create_a_document_or_touch_the_clipboard() {
    use ow_platform::clipboard::ClipboardPort;
    let (audio, mic) = ow_audio::FakeAudioBackend::manual(16_000, 1);
    let h = common::with_audio(vec![], false, audio, None);
    let c = &h.controller;
    h.clipboard.simulate_external_copy("keep");
    let id = c.start_walkthrough("Empty".into()).unwrap().id;
    let folder = c.save_folders().captures.join(&id);
    assert!(mic.push_frames(vec![0.; 8_192]));
    wait_for_walkthrough_pcm(&folder, 16_384);
    assert!(c.stop_interactive_walkthrough(&id).unwrap().is_none());
    assert!(c.get_walkthrough_detail(&id).is_none());
    assert!(!folder.exists());
    assert_eq!(h.clipboard.read_text().unwrap().as_deref(), Some("keep"));
    assert!(c.walkthrough_ready().is_none());
    assert!(c.query_history(Default::default()).unwrap().is_empty());
    assert_eq!(h.speech.transcribe_calls(), 0);
}

#[test]
fn switching_to_a_server_does_not_send_an_older_walkthrough_without_approval() {
    use std::sync::Arc;
    let h = common::build_harness(vec![]);
    let c = Arc::new(h.controller);
    let id = c.start_walkthrough("Local draft".into()).unwrap().id;
    let folder = c.save_folders().captures.join(&id);
    wait_for_walkthrough_pcm(&folder, 12_800);
    h.speech
        .push_response(Err(ow_engine::EngineError::Inference("Stopped".into())));
    assert!(c.stop_walkthrough(&id).is_err());
    let audio = std::fs::read(folder.join("audio.wav")).unwrap();
    let trap = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    trap.set_nonblocking(true).unwrap();
    let address = trap.local_addr().unwrap().to_string();
    c.update_settings(UiAppSettingsPatch {
        selected_backend: Some("openai_api".into()),
        speech_endpoint_id: Some("custom".into()),
        speech_server: Some(ow_core::speech_endpoints::SpeechServerEdit {
            id: "custom".into(),
            base_url: format!("http://{address}/v1"),
            api_key_env: String::new(),
            model: "local-id".into(),
        }),
        ..Default::default()
    })
    .unwrap();
    for resume in [false, true] {
        let before = h.emitter.events().len();
        let request = {
            let c = Arc::clone(&c);
            let id = id.clone();
            std::thread::spawn(move || {
                if resume {
                    c.resume_walkthrough(&id, false, None)
                        .unwrap_err()
                        .to_string()
                } else {
                    c.recover_walkthrough(&id).unwrap_err().to_string()
                }
            })
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some((_, event)) =
                h.emitter
                    .events()
                    .into_iter()
                    .skip(before)
                    .find(|(name, data)| {
                        name == "consent:request" && data["kind"] == "walkthrough_audio"
                    })
            {
                assert!(event["destination"].as_str().unwrap().contains(&address));
                assert!(
                    c.desktop_consent_gate()
                        .respond(event["requestId"].as_str().unwrap(), false)
                );
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "missing consent request"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(request.join().unwrap().contains("not sent"));
        assert_eq!(
            trap.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        assert_eq!(std::fs::read(folder.join("audio.wav")).unwrap(), audio);
        assert_eq!(c.get_walkthrough_detail(&id).unwrap().status, "interrupted");
    }
}

#[test]
fn stopping_walkthrough_transcription_preserves_the_draft_without_publishing() {
    use std::sync::{Arc, Mutex, mpsc};
    let h = common::build_harness(vec![]);
    let c = Arc::new(h.controller);
    let (entered, start) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    let wait = Mutex::new(Some(wait));
    h.speech.set_responder(move |_, _| {
        if let Some(rx) = wait.lock().unwrap().take() {
            entered.send(()).unwrap();
            rx.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        Ok(Transcript {
            text: "Paused guide".into(),
            ..Default::default()
        })
    });
    let id = c.start_walkthrough("Pause job".into()).unwrap().id;
    let folder = c.save_folders().captures.join(&id);
    wait_for_walkthrough_pcm(&folder, 12_800);
    let handle = {
        let c = Arc::clone(&c);
        let id = id.clone();
        std::thread::spawn(move || c.stop_walkthrough(&id))
    };
    start.recv_timeout(Duration::from_secs(10)).unwrap();
    let job = c.walkthrough_writing().unwrap();
    assert_eq!(job.section.unwrap().index, 1);
    assert!(!c.cancel_walkthrough_writeup(&id, "previous"));
    assert!(c.cancel_walkthrough_writeup(&id, &job.operation));
    resume.send(()).unwrap();
    assert!(handle.join().unwrap().is_err());
    assert!(c.walkthrough_writing().is_none());
    assert_eq!(c.get_walkthrough_detail(&id).unwrap().status, "interrupted");
    assert!(folder.join("draft.json").is_file());
    assert!(c.query_history(Default::default()).unwrap().is_empty());
    let finished = c.recover_walkthrough(&id).unwrap().unwrap();
    assert_eq!(finished.trailing_narration, "Paused guide");
    assert_eq!(c.query_history(Default::default()).unwrap().len(), 1);
}

// The manual microphone does not feed more blocks while a screenshot is
// encoded. Keep that work and the writer's PDF setup within their real
// deadlines even in an unoptimized build.
const SMALL_SHOT: CaptureRegionInput = CaptureRegionInput {
    x: 0,
    y: 0,
    width: 64,
    height: 48,
};

#[test]
fn walkthrough_transcribes_each_side_of_one_screenshot_on_the_chosen_server() {
    use axum::{Json, Router, body::Bytes, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&calls);
    let server = Router::new().route(
        "/v1/audio/transcriptions",
        post(move |body: Bytes| async move {
            assert!(body.windows(4).any(|s| s == b"RIFF"));
            assert!(body.windows(8).any(|s| s == b"local-id"));
            assert!(!body.windows(9).any(|s| s == b"image/png"));
            let text = match observed.fetch_add(1, Ordering::SeqCst) {
                0 => "Before picture",
                1 => "After picture",
                _ => panic!("unexpected transcription request"),
            };
            Json(serde_json::json!({"text":text}))
        }),
    );
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let addr = rt.block_on(async {
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = tcp.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(tcp, server).await.unwrap() });
        addr
    });
    let (audio, mic) = ow_audio::FakeAudioBackend::manual(16_000, 1);
    let h = common::with_audio(vec![], false, audio, None);
    let c = &h.controller;
    c.update_settings(UiAppSettingsPatch {
        selected_backend: Some("openai_api".into()),
        speech_endpoint_id: Some("custom".into()),
        speech_server: Some(ow_core::speech_endpoints::SpeechServerEdit {
            id: "custom".into(),
            base_url: format!("http://{addr}/v1"),
            api_key_env: String::new(),
            model: "local-id".into(),
        }),
        ..Default::default()
    })
    .unwrap();
    let id = c.start_walkthrough("Route check".into()).unwrap().id;
    let folder = c.save_folders().captures.join(&id);
    let samples: Vec<_> = (0..8_192)
        .map(|i| if i % 32 < 16 { 0.35 } else { -0.35 })
        .collect();
    assert!(mic.push_frames(samples.clone()));
    wait_for_walkthrough_pcm(&folder, 16_384);
    c.capture_walkthrough_shot(&id, Some(SMALL_SHOT)).unwrap();
    assert!(mic.push_frames(samples));
    wait_for_walkthrough_pcm(&folder, 32_768);
    let detail = c.stop_walkthrough(&id).unwrap().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(detail.shots[0].narration, "Before picture");
    assert_eq!(detail.trailing_narration, "After picture");
    assert_eq!(h.speech.transcribe_calls(), 0);
    let entries = c.query_history(Default::default()).unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry.source, "walkthrough");
    assert_eq!(
        entry.text,
        "Before picture\n\n[Screenshot 1]\n\nAfter picture"
    );
    assert!(entry.reference.is_some());
    assert_eq!(entry.reference, detail.reference);
    assert!(Path::new(entry.audio_path.as_ref().unwrap()).is_file());
    assert!(c.delete_history_entry(&entry.id).unwrap());
    assert!(c.get_walkthrough_detail(&id).is_some());
}

#[test]
fn held_walkthrough_note_is_checkpointed_ends_on_pause_and_stays_out_of_exports() {
    let (audio, microphone) = ow_audio::FakeAudioBackend::manual(16_000, 1);
    let h = common::with_audio(vec![], false, audio, None);
    let c = std::sync::Arc::new(h.controller);
    let detail = c
        .start_interactive_walkthrough("Agent note".into(), false, Some("Walkthrough".into()))
        .unwrap();
    let id = &detail.id;
    assert!(detail.notes_enabled);
    let folder = c.save_folders().captures.join(id);
    c.hold_walkthrough_note(id, true).unwrap();
    let checkpoint = || {
        ow_walkthrough::session::read_draft(&folder)
            .unwrap()
            .notes_s
    };
    assert_eq!(checkpoint()[0][1], None);
    // Notes under 0.25 s are dropped, so all 0.4 s of audio must arrive while the note is held.
    // The recorder's clock trails its journal by at most one block of 1024 samples.
    let samples: Vec<f32> = (0..6_400)
        .map(|i| if i % 32 < 16 { 0.35 } else { -0.35 })
        .collect();
    let pcm_bytes = samples.len() as u64 * 2;
    assert!(microphone.push_frames(samples));
    wait_for_walkthrough_pcm(&folder, pcm_bytes);
    c.pause_walkthrough(id, true).unwrap();
    assert!(checkpoint()[0][1].is_some());
    assert!(c.hold_walkthrough_note(id, true).is_err());
    let notes: Vec<_> = h
        .emitter
        .events()
        .into_iter()
        .filter_map(|(event, payload)| (event == "walkthrough:note").then_some(payload))
        .collect();
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0]["walkthroughId"], id.as_str());
    assert_eq!(notes[0]["held"], true);
    assert_eq!(notes[1]["held"], false);
    assert_eq!(notes[1]["atSec"].as_f64(), checkpoint()[0][1]);
    c.pause_walkthrough(id, false).unwrap();
    c.capture_walkthrough_shot(id, Some(SMALL_SHOT)).unwrap();
    h.speech.push_response(Ok(Transcript {
        text: "Only for the writer".into(),
        ..Default::default()
    }));
    let saved = c.stop_walkthrough(id).unwrap().unwrap();
    assert_eq!(saved.shots[0].agent_notes, ["Only for the writer"]);
    let doc = ow_walkthrough::storage::load_document(&folder).unwrap();
    assert_eq!(
        ow_walkthrough::library::held_notes(&doc)[0].text,
        "Only for the writer"
    );
    assert!(
        !std::fs::read_to_string(folder.join("walkthrough.md"))
            .unwrap()
            .contains("Only for the writer")
    );
    let history = c.query_history(Default::default()).unwrap();
    assert_eq!(history[0].text, "[Screenshot 1]");
    let copy =
        ow_audio::wav::read_wav_i16(Path::new(history[0].audio_path.as_ref().unwrap())).unwrap();
    assert!(copy.samples.iter().all(|s| *s == 0));
    assert_eq!(h.speech.transcribe_calls(), 1);
}

#[test]
#[ignore = "requires local Python OpenWhisper, uses only temporary settings"]
fn python_and_rust_exchange_walkthrough_styles_and_retention() {
    use ow_walkthrough::library::{PromptEdit, PromptState};
    let h = common::make_harness(vec![], true);
    let c = &h.controller;
    let settings = c.paths().settings_file();
    let root = h._temp.path();
    let retention = c.walkthrough_retention();
    c.prune_walkthroughs(Some((&retention, 90))).unwrap();
    let state = c
        .edit_walkthrough_prompt(PromptEdit::Save {
            name: "Screen report".into(),
            instructions: "One section per screen.".into(),
            preserve_prompt: false,
        })
        .unwrap();
    let output = Command::new(std::env::var_os("OW_QT_PYTHON").expect("set OW_QT_PYTHON"))
        .current_dir(root)
        .env("OPENWHISPER_DATA_DIR", root)
        .env("HOME", root)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("QT_QPA_PLATFORM", "offscreen")
        .arg("-c")
        .arg(
            r#"
import json,os,sys
from pathlib import Path
sys.path.insert(0, os.environ["OW_QT_SOURCE"])
from services.walkthrough import styles, library
settings, captures = map(Path,sys.argv[1:])
assert library.retention_days(captures) == 90
library.set_retention(captures, 19)
prefs = json.loads(settings.read_text(encoding="utf-8"))
selected = styles.style_for(prefs["walkthrough_write_up_instructions"], styles.load_styles(prefs))
assert selected.name == "Screen report" and selected.instructions == "One section per screen."
updated = styles.save_style(prefs,"SCREEN REPORT","Python revision")
assert updated.id == selected.id
settings.write_text(json.dumps(prefs), encoding="utf-8")
"#,
        )
        .arg(&settings)
        .arg(&retention.root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(c.walkthrough_retention().days, 19);
    let prefs: ow_core::AppSettings =
        serde_json::from_slice(&std::fs::read(settings).unwrap()).unwrap();
    let reopened = PromptState::read(&prefs.walkthroughs);
    assert_eq!(reopened.styles.len(), state.styles.len());
    assert_eq!(
        reopened.styles.last().unwrap().id,
        state.styles.last().unwrap().id
    );
    assert_eq!(
        reopened.styles.last().unwrap().instructions,
        "Python revision"
    );
    assert_eq!(reopened.instructions, state.instructions);
}

#[test]
#[ignore = "requires Python OpenWhisper, uses only a temporary profile, no real credentials"]
fn python_and_rust_agree_on_the_saved_pairing_slot() {
    let h = common::build_harness(vec![]);
    let paths = h.controller.paths();
    let output = Command::new(std::env::var_os("OW_QT_PYTHON").expect("set OW_QT_PYTHON"))
        .current_dir(&paths.data_dir)
        .env("OPENWHISPER_DATA_DIR", &paths.data_dir)
        .env("HOME", &paths.data_dir)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env(
            "PYTHONPATH",
            std::env::var_os("OW_QT_SOURCE").expect("set OW_QT_SOURCE"),
        )
        .arg("-c")
        .arg(
            r#"
from services.remote_asr.settings import token_credential
print(token_credential())
"#,
        )
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        ow_remote::pairing::profile_credential(paths)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leaving_the_pairing_page_cancels_a_running_approval_wait() {
    use openwhisper_app_lib::servers::ServerPortOverrides;
    use std::sync::Arc;
    let h = common::build_harness(vec![]);
    let c = Arc::new(h.controller);
    c.servers().set_port_overrides(ServerPortOverrides {
        remote_host_port: Some(0),
        ..Default::default()
    });
    let host = c.set_remote_host_mode(true).await.unwrap();
    let challenge = c
        .request_remote_pair(
            format!("127.0.0.1:{}", host.host_bind_port),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    assert!(
        challenge
            .fingerprint
            .eq_ignore_ascii_case(host.host_fingerprint.as_deref().unwrap())
    );
    let waiter = {
        let client = Arc::clone(&c);
        let id = challenge.request_id.clone();
        tokio::task::spawn_blocking(move || client.confirm_remote_pair(&id, true))
    };
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(!waiter.is_finished());
    let status = c.confirm_remote_pair(&challenge.request_id, false).unwrap();
    assert!(status.paired_host_name.is_none());
    assert!(
        tokio::time::timeout(Duration::from_secs(3), waiter)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    assert!(c.confirm_remote_pair(&challenge.request_id, true).is_err());
    assert!(openwhisper_app_lib::remote_ai::pairing_of(&c)().is_none());
    c.set_remote_host_mode(false).await.unwrap();
}

#[test]
fn live_walkthrough_edits_preserve_identity_and_cancel_cannot_delete_a_finished_guide() {
    use ow_walkthrough::desktop::LiveBoardEdit::{Down, Remove, Undo, Up};
    let h = common::build_harness(vec![]);
    let c = &h.controller;
    let id = c.start_walkthrough("Live edits".into()).unwrap().id;
    // A fast board edit can pause the scripted microphone before its first
    // callback, which would test empty-audio recovery instead of editing.
    wait_for_walkthrough_pcm(&c.save_folders().captures.join(&id), 2_048);
    let snap = || {
        c.capture_walkthrough_shot(&id, None)
            .unwrap()
            .shots
            .last()
            .unwrap()
            .id
            .clone()
    };
    let a = snap();
    let b = snap();
    let last = snap();
    c.pause_walkthrough(&id, true).unwrap();
    let edit = |action| c.edit_walkthrough_board(&id, action);
    let moved = edit(Up {
        shot_id: last.clone(),
    })
    .unwrap();
    assert_eq!(moved.shots[1].id, last);
    assert!(edit(Down { shot_id: b.clone() }).is_err());
    let after = edit(Undo).unwrap();
    assert_eq!(after.shots[0].id, a);
    assert_eq!(after.shots[1].id, b);
    assert_eq!(after.shots[1].step_number, 2);
    assert_eq!(after.shots[1].title, "Step 2");
    assert!(edit(Remove { shot_id: last }).is_err());
    let removed = edit(Remove { shot_id: a }).unwrap();
    assert_eq!(removed.shot_count, 1);
    assert_eq!(removed.shots[0].id, b);
    let finished = c.stop_walkthrough(&id).unwrap().unwrap();
    assert_eq!(finished.status, "ready");
    assert_eq!(finished.shots[0].id, b);
    assert!(edit(Undo).is_err());
    assert!(!c.cancel_walkthrough(&id).unwrap());
    assert!(c.get_walkthrough_detail(&id).is_some());
    assert!(c.delete_walkthrough(&id).unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Python OpenWhisper and its test dependencies"]
async fn rust_manages_an_original_python_model_catalog() {
    use ow_remote::models::ModelRequest::*;
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    let root = tempfile::tempdir().unwrap();
    let mut peer = Command::new(std::env::var_os("OW_QT_PYTHON").expect("set OW_QT_PYTHON"))
        .current_dir(root.path())
        .env("OPENWHISPER_DATA_DIR", root.path())
        .env("HOME", root.path())
        .env("HF_HUB_OFFLINE", "1")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env(
            "PYTHONPATH",
            std::env::var_os("OW_QT_SOURCE").expect("set OW_QT_SOURCE"),
        )
        .arg("-c")
        .arg(
            r#"
import json, sys
from services.remote_asr.host import DeviceRegistry, SpeechHost
from services.remote_asr.tls import ensure_host_identity
from services.remote_asr.model_management import HostModelManager
from services.speech import hf_access
from services.update import components
from services.system import gpu_info
from tests.fakes.remote import FakeEngine, ListStore

engine, store = FakeEngine(), ListStore()
manager = HostModelManager()
calls = []
gpu_info.nvidia_gpu = lambda: None
components.is_installed = lambda component: 'install_runtime' in calls
hf_access.is_model_cached = lambda model: model == 'parakeet-v3' and 'download_model' in calls
def manage(op, fields, device_name):
    if op == 'model_catalog':
        return dict(manager.catalog(), engine=engine.describe(), can_install_runtime=True,
                    can_select=True, installation={}, engine_loading=False, runtime={})
    assert fields['model'] == 'parakeet-v3' and fields['family'] == 'parakeet'
    if op == 'install_runtime':
        assert fields['device'] == 'cpu'
    calls.append(op)
    return {}
from services.remote_asr.runtime import runtime_state, validate_runtime
from services.settings import settings_manager
components.read_manifest = lambda key: {"version":"0.6.0-linux"}
def configure(family, model, changes, name):
    updates = validate_runtime(engine.describe(), family, model, changes)
    settings_manager.update_settings(updates)
    calls.append(changes)
    return engine.describe()
def select(family, model, name, device=None):
    if device:
        assert (family,model,device) == ('parakeet','parakeet-v3','cpu')
        calls.append('select_model')
    else:
        assert (family,model) == ('cohere_transcribe','cohere-transcribe-2.0-nano')
        engine.family,engine.model = family,model
        calls.append('ready_model')
    return engine.describe()
host = SpeechHost(engine_provider=lambda:engine, registry=DeviceRegistry(store.load,store.save),
    identity=ensure_host_identity('host'),host_name='Model server',
    model_management=lambda:len(calls)<4,manage_models=manage,select_model=select,
    models=lambda:[dict(family='cohere_transcribe',model='cohere-transcribe-2.0-nano',label='Cohere')],
    runtime=lambda:runtime_state(engine.describe()), configure_runtime=configure)
try:
    port = host.start(port=0,bind='127.0.0.1')
    print(json.dumps([port,host.open_pairing()]),flush=True)
    sys.stdin.readline()
    assert calls == ['download_model','install_runtime','select_model',{'device':'cpu'},
                     {'language':'ru'},'ready_model',{'transcript_style':'verbatim'}], calls
    assert not engine.calls
finally:
    host.stop()
"#,
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(peer.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let (port, code): (u16, String) = serde_json::from_str(&line).expect("Python host ready");
    let h = common::build_harness(vec![]);
    let ctrl = std::sync::Arc::new(h.controller);
    let paired = ctrl
        .request_remote_pair(format!("127.0.0.1:{port}"), None, Some(code), None)
        .await
        .unwrap();
    assert_eq!(paired.status, "paired");
    let catalog = ctrl
        .remote_model_request(ModelCatalog { scope: None })
        .await
        .unwrap()
        .unwrap();
    let scope = catalog.scope;
    let item = catalog
        .models
        .iter()
        .find(|m| m.model == "parakeet-v3")
        .unwrap();
    assert!(!item.cached && !item.runtime_ready);
    let model = item.model.clone();
    let family = item.family.clone();
    let device = "cpu".to_owned();
    for action in [
        DownloadModel {
            scope: scope.clone(),
            family: family.clone(),
            model: model.clone(),
        },
        InstallRuntime {
            scope: scope.clone(),
            family: family.clone(),
            model: model.clone(),
            device: device.clone(),
        },
        SelectModel {
            scope: scope.clone(),
            family,
            model,
            device: Some(device),
        },
    ] {
        assert!(ctrl.remote_model_request(action).await.unwrap().is_none());
    }
    let catalog = ctrl
        .remote_model_request(ModelCatalog { scope: Some(scope) })
        .await
        .unwrap()
        .unwrap();
    assert!(
        catalog
            .models
            .iter()
            .any(|m| m.model == "parakeet-v3" && m.cached && m.runtime_ready)
    );
    use ow_remote::controls::{Changes, ControlRequest};
    let read = || ctrl.remote_engine_request(ControlRequest::Inspect);
    let first = read().await.unwrap().unwrap();
    for settings in [
        Changes {
            device: Some("cpu".into()),
            ..Default::default()
        },
        Changes {
            language: Some("ru".into()),
            ..Default::default()
        },
    ] {
        ctrl.remote_engine_request(ControlRequest::Configure {
            scope: first.scope.clone(),
            family: first.engine.family.clone(),
            model: first.engine.model.clone(),
            settings,
        })
        .await
        .unwrap();
    }
    let updated = read().await.unwrap().unwrap();
    assert!(!updated.can_manage && updated.can_configure);
    assert_eq!(updated.runtime.selected.language, "ru");
    assert_eq!(updated.runtime.selected.device, "cpu");
    ctrl.remote_engine_request(ControlRequest::Select {
        scope: first.scope,
        family: first.engine.family,
        model: first.engine.model,
        target: updated.models[0].clone(),
    })
    .await
    .unwrap();
    let cohere = read().await.unwrap().unwrap();
    assert_eq!(cohere.runtime.transcript_styles, ["verbatim", "clean"]);
    ctrl.remote_engine_request(ControlRequest::Configure {
        scope: cohere.scope,
        family: cohere.engine.family,
        model: cohere.engine.model,
        settings: Changes {
            transcript_style: Some("verbatim".into()),
            ..Default::default()
        },
    })
    .await
    .unwrap();
    assert_eq!(
        read()
            .await
            .unwrap()
            .unwrap()
            .runtime
            .selected
            .transcript_style,
        "verbatim"
    );
    drop(peer.stdin.take());
    assert!(peer.wait().unwrap().success());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Python OpenWhisper and its test dependencies"]
async fn python_reads_the_rust_desktop_model_catalog() {
    use openwhisper_app_lib::servers::ServerPortOverrides;
    // Keep the temporary component store alive for the full connection.
    let common::TestHarness {
        controller, _temp, ..
    } = common::build_harness(vec![]);
    let ctrl = std::sync::Arc::new(controller);
    ctrl.servers().set_port_overrides(ServerPortOverrides {
        history_api_port: Some(0),
        mcp_port: Some(0),
        remote_host_port: Some(0),
        meeting_dashboard_port: Some(0),
        invite_port: Some(0),
    });
    ctrl.patch_core_settings(
        serde_json::json!({"remote_host_model_management":true})
            .as_object()
            .unwrap(),
    )
    .unwrap();
    let status = ctrl.set_remote_host_mode(true).await.unwrap();
    let code = ctrl.generate_remote_pair_code().unwrap().code;
    let root = tempfile::tempdir().unwrap();
    let result = Command::new(std::env::var_os("OW_QT_PYTHON").expect("set OW_QT_PYTHON"))
        .current_dir(root.path())
        .env("OPENWHISPER_DATA_DIR", root.path())
        .env("HOME", root.path())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env(
            "PYTHONPATH",
            std::env::var_os("OW_QT_SOURCE").expect("set OW_QT_SOURCE"),
        )
        .arg("-c")
        .arg(
            r#"
import sys, time
from services.remote_asr.client import pair_with_host, RemoteConnection, RemoteRequestError
from services.remote_asr import discovery
# A failed loopback handshake must not start a LAN search from the test process.
discovery.find_host = lambda *args, **kwargs: None
port = int(sys.argv[1])
pair = pair_with_host('127.0.0.1',port,sys.argv[2],'Python model client')
conn = RemoteConnection('127.0.0.1',port,pair.token,pair.fingerprint)
idle = RemoteConnection('127.0.0.1',port,pair.token,pair.fingerprint)
try:
    ready = conn.connect()
    assert ready['capabilities']['model_management']
    assert ready['capabilities']['runtime_installation']
    reply = conn.request('model_catalog')
    assert reply['download'] == {} and reply['installation'] == {}
    assert reply['engine_by_backend']['parakeet'] == 'nemo_speech'
    assert reply['can_select'] and reply['can_install_runtime']
    assert 'gpu' in reply['runtime'] and 'available' in reply['engine']
    entry = next(m for m in reply['models'] if m['model'] == 'parakeet-v3')
    assert not entry['cached'] and not entry['runtime_ready']
    cpu = next(dep for dep in entry['dependencies'] if dep['device'] == 'cpu')
    assert cpu['installable'] and cpu['download_bytes'] > 0
    assert not {'path','archives','url'} & cpu.keys()
    for op in ('select_model','download_model'):
        try:
            conn.request(op, family='parakeet', model='parakeet-v3')
        except RemoteRequestError as err:
            assert any(word in str(err).lower() for word in ('download','consent')), err
        else:
            raise AssertionError('host accepted uncached model without download permission')
    assert conn.request('model_catalog')['download'] == {}
    assert ready['runtime']['devices'] == ['auto','cpu']
    assert ready['runtime']['compute_types'] == {}
    assert 'transcript_styles' not in ready['runtime']
    for changes in ({'transcript_style':'verbatim'},{'device':'cuda'},{'compute_type':'int8'},{'command':'other'}):
        try:
            conn.request('configure_runtime',family='parakeet',model='parakeet-v3',settings=changes)
        except RemoteRequestError:
            pass
        else:
            raise AssertionError(changes)
    assert idle.connect()['runtime']['selected']['language'] != 'es'
    reply = conn.request('configure_runtime',family='parakeet',model='parakeet-v3',settings={'language':'es'})
    assert reply['runtime']['selected']['language'] == 'es'
    deadline = time.monotonic() + 4
    while idle.alive and time.monotonic() < deadline:
        time.sleep(.01)
    assert idle.closed_for_engine_change, 'Python speech link retained stale language'
finally:
    idle.close()
    conn.close()
"#,
        )
        .arg(status.host_bind_port.to_string())
        .arg(code)
        .output()
        .unwrap();
    ctrl.set_remote_host_mode(false).await.unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn empty_final_recovers_only_this_recordings_unsaved_words() {
    use ow_platform::clipboard::ClipboardPort;
    let h = common::build_harness(vec![]);
    let ctrl = &h.controller;
    ctrl.update_settings(UiAppSettingsPatch {
        streaming_enabled: Some(true),
        auto_paste: Some(true),
        copy_to_clipboard: Some(true),
        cleanup_enabled: Some(false),
        ..Default::default()
    })
    .unwrap();
    h.clipboard.write_text("keep this").unwrap();
    // The fake source is shorter than the first three-second preview window.
    // A healthy final result must be the only decode for that recording.
    let record = || {
        ctrl.start_dictation().unwrap();
        std::thread::sleep(Duration::from_millis(120));
        ctrl.stop_dictation().unwrap().entry
    };
    h.speech.push_response(Ok(Transcript::default()));
    h.speech.push_response(Ok(Transcript {
        text: "These words survived.".into(),
        ..Default::default()
    }));
    assert!(record().is_none());
    assert_eq!(h.speech.transcribe_calls(), 2);
    let events = h.emitter.events();
    let saved = events
        .iter()
        .filter(|(event, _)| event == "dictation:unsaved-preview")
        .collect::<Vec<_>>();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].1["text"], "These words survived.");
    assert!(events.iter().any(|(event,p)| event == "openwhisper://event" && p.to_string().contains("no_speech")));
    assert!(!events.iter().any(|(event, _)| event == "dictation:preview"));
    assert!(ctrl.query_history(Default::default()).unwrap().is_empty());
    assert!(h.keys.actions().is_empty());
    assert_eq!(
        h.clipboard.read_text().unwrap().as_deref(),
        Some("keep this")
    );
    assert!(ctrl.busy_reasons().is_empty());

    h.speech.push_response(Ok(Transcript {
        text: "A new recording.".into(),
        ..Default::default()
    }));
    assert_eq!(record().unwrap().raw_text, "A new recording.");
    assert_eq!(h.speech.transcribe_calls(), 3);
    ctrl.update_settings(UiAppSettingsPatch {
        streaming_enabled: Some(false),
        ..Default::default()
    })
    .unwrap();
    h.speech.push_response(Ok(Transcript::default()));
    assert!(record().is_none());
    assert_eq!(h.speech.transcribe_calls(), 4);
    assert_eq!(
        h.emitter
            .events()
            .iter()
            .filter(|(event, _)| event == "dictation:unsaved-preview")
            .count(),
        1
    );
    assert_eq!(ctrl.query_history(Default::default()).unwrap().len(), 1);
}

#[test]
fn cancel_after_stop_num_minus_interrupts_decode_and_does_not_poison_next_recording() {
    use ow_platform::clipboard::ClipboardPort;
    use ow_platform::hotkeys::RawInputEvent;
    use std::sync::Arc;

    let h = common::build_harness(vec![]);
    let diagnostics =
        ow_platform::diagnostics::Diagnostics::start(h.controller.paths().log_dir.clone());
    let ctrl = Arc::new(h.controller.with_diagnostics(diagnostics.clone()));
    ctrl.update_settings(UiAppSettingsPatch {
        cancel_hotkey: Some("kp -".into()),
        auto_paste: Some(true),
        copy_to_clipboard: Some(true),
        cleanup_enabled: Some(true),
        streaming_enabled: Some(true),
        ..Default::default()
    })
    .unwrap();
    let runtime = ctrl.hotkey_runtime();
    runtime.start(ctrl.clone());
    let subtract = ow_platform::hotkeys::win32_vk_to_key_name(0x6d).unwrap();
    h.clipboard.write_text("keep this").unwrap();
    h.speech.set_latency(Duration::from_secs(5));
    ctrl.start_dictation().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let worker = ctrl.clone();
    let stop = std::thread::spawn(move || worker.stop_dictation());
    for _ in 0..200 {
        if h.speech.transcribe_calls() > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(h.speech.transcribe_calls(), 1);
    assert_eq!(ctrl.get_dictation_state(), DictationState::Transcribing);
    let then = std::time::Instant::now();
    for (pressed, timestamp_secs) in [(true, 1.), (false, 1.1)] {
        assert!(
            h.hotkeys
                .inject_event(RawInputEvent::Key {
                    key: subtract.clone(),
                    pressed,
                    injected: false,
                    extra_info: 0,
                    timestamp_secs,
                })
                .swallow
        );
    }
    let result = stop.join().unwrap().unwrap();
    assert!(then.elapsed() < Duration::from_secs(3));
    assert!(result.entry.is_none());
    assert_eq!(result.state, DictationState::Idle);
    runtime.stop(&ctrl);
    assert!(ctrl.busy_reasons().is_empty());
    assert!(h.llm.recorded_requests().is_empty());
    assert!(h.keys.actions().is_empty());
    assert!(ctrl.copy_last_raw_dictation().unwrap().is_none());
    assert_eq!(
        h.clipboard.read_text().unwrap().as_deref(),
        Some("keep this")
    );
    assert!(ctrl.query_history(Default::default()).unwrap().is_empty());
    let files: Vec<_> = std::fs::read_dir(&ctrl.paths().recordings_dir)
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "wav"))
        .collect();
    assert_eq!(files.len(), 1);
    assert!(files[0].metadata().unwrap().len() > 44);
    let events = h.emitter.events();
    assert!(!events.iter().any(|(e, _)| e == "dictation:unsaved-preview"));
    let names: Vec<_> = events
        .iter()
        .filter(|(e, _)| e == "openwhisper://event")
        .map(|(_, p)| p["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        names.iter().filter(|&&e| e == "recording.canceled").count(),
        1
    );
    assert_eq!(
        names
            .iter()
            .filter(|&&e| e == "transcription.failed")
            .count(),
        1
    );
    assert!(names.ends_with(&["recording.canceled", "transcription.failed"]));
    assert!(!names.contains(&"history.saved"));
    assert!(
        events
            .iter()
            .any(|(_, p)| p["type"] == "transcription.failed" && p["data"]["error"] == "canceled")
    );

    ctrl.cancel_dictation().unwrap();
    h.speech.set_latency(Duration::ZERO);
    h.speech.push_response(Ok(Transcript {
        text: "Fresh take.".into(),
        ..Default::default()
    }));
    ctrl.start_dictation().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        ctrl.stop_dictation().unwrap().entry.unwrap().raw_text,
        "Fresh take."
    );
    ctrl.cancel_dictation().unwrap();
    assert_eq!(ctrl.query_history(Default::default()).unwrap().len(), 1);
    assert!(diagnostics.close());
    let metrics = ow_platform::diagnostics::read_bounded_json(
        &ctrl
            .paths()
            .log_dir
            .join(ow_platform::diagnostics::METRICS_NAME),
    )
    .unwrap();
    assert_eq!(metrics["cancel_s"].as_array().unwrap().len(), 1);
    assert_eq!(metrics["stop_to_result_s"].as_array().unwrap().len(), 1);
    assert_eq!(metrics["stop_to_paste_s"].as_array().unwrap().len(), 1);
}

fn assert_cues(playback: &ow_audio::FakePlaybackBackend, names: &[&str]) {
    let expected: Vec<_> = names
        .iter()
        .map(|name| {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../crates/ow-audio/assets")
                .join(format!("{name}.wav"));
            ow_audio::probe_wav_header(&path).unwrap().num_frames
        })
        .collect();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let played: Vec<_> = playback.records().iter().map(|s| s.total_frames).collect();
        if played.len() >= expected.len() || std::time::Instant::now() >= deadline {
            assert_eq!(played, expected, "expected {names:?}");
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn recording_feedback_follows_delivery_before_history_and_skips_failed_pastes() {
    let h = common::build_harness(vec![]);
    let c = &h.controller;
    let take = |paste, copy| {
        c.update_settings(UiAppSettingsPatch {
            auto_paste: Some(paste),
            copy_to_clipboard: Some(copy),
            cleanup_enabled: Some(false),
            streaming_enabled: Some(false),
            ..Default::default()
        })
        .unwrap();
        h.speech.push_response(Ok(Transcript {
            text: "Hello".into(),
            ..Default::default()
        }));
        c.start_dictation().unwrap();
        std::thread::sleep(Duration::from_millis(80));
        assert!(c.stop_dictation().unwrap().entry.is_some());
    };

    take(true, true);
    assert_cues(&h.playback, &["start", "finish", "landed"]);
    let events = h.emitter.events();
    let overlay = |state| {
        events
            .iter()
            .position(|(name, p)| name == "overlay:state" && p["state"] == state)
            .unwrap()
    };
    let event = |kind| events.iter().position(|(_, p)| p["type"] == kind).unwrap();
    assert!(overlay("Recording") < event("recording.started"));
    assert!(overlay("Hidden") < event("history.saved"));

    take(false, true);
    let mut expected = vec!["start", "finish", "landed", "start", "finish", "landed"];
    assert_cues(&h.playback, &expected);
    // Let the stop sound finish so a rapid restart can't mask a spurious
    // delivery cue on either of the next two takes.
    h.speech.set_latency(Duration::from_millis(200));
    h.keys.fail_next("paste blocked");
    take(true, true);
    take(false, false);
    expected.extend(["start", "finish", "start", "finish"]);
    c.patch_core_settings(
        serde_json::json!({"recording_sounds":false})
            .as_object()
            .unwrap(),
    )
    .unwrap();
    take(true, true);
    assert_cues(&h.playback, &expected);
}

#[test]
fn cancel_after_stop_during_post_roll_discards_audio_and_preview() {
    let (backend, injector) = ow_audio::FakeAudioBackend::manual(16_000, 1);
    let h = common::with_audio(vec![], false, backend, None);
    let ctrl = &h.controller;
    ctrl.start_dictation().unwrap();
    assert!(injector.push_frames(vec![0.2; 3200]));
    std::thread::scope(|s| {
        let worker = s.spawn(|| ctrl.stop_dictation());
        assert_cues(&h.playback, &["start", "finish"]);
        assert!(!worker.is_finished(), "stop cue waited for post-roll");
        assert!(
            h.emitter
                .events()
                .iter()
                .any(|(e, p)| e == "overlay:state" && p["processingStage"] == "processing")
        );
        assert!(ctrl.stop_dictation().unwrap().entry.is_none());
        ctrl.cancel_dictation().unwrap();
        ctrl.cancel_dictation().unwrap();
        assert!(worker.join().unwrap().unwrap().entry.is_none());
    });
    assert_cues(&h.playback, &["start", "finish", "cancel"]);
    assert_eq!(ctrl.get_dictation_state(), DictationState::Idle);
    assert_eq!(h.speech.transcribe_calls(), 0);
    assert!(ctrl.query_history(Default::default()).unwrap().is_empty());
    assert!(
        !std::fs::read_dir(&ctrl.paths().recordings_dir)
            .unwrap()
            .flatten()
            .any(|e| e.path().extension().is_some_and(|ext| ext == "wav"))
    );
    let events = h.emitter.events();
    assert_eq!(
        events
            .iter()
            .filter(|(_, p)| p["type"] == "recording.canceled")
            .count(),
        1
    );
    assert!(!events.iter().any(|(e, _)| e == "dictation:unsaved-preview"));
    assert!(ctrl.busy_reasons().is_empty());
}

#[test]
fn incremental_dictation_processes_completed_audio_before_stop_and_preserves_wav_tail() {
    use ow_engine::backend::{MAX_WINDOW_SAMPLES, split_window_point};
    use ow_platform::clipboard::ClipboardPort;
    use std::sync::mpsc;
    let h = common::with_input(
        vec![],
        false,
        ow_audio::FakeAudioSource::Sine {
            freq_hz: 440.0,
            amplitude: 0.35,
            duration_ms: 36_000,
            sample_rate: 16_000,
            channels: 1,
        },
        None,
    );
    h.audio.set_scripted_pacing(4000, Duration::from_millis(3));
    let ctrl = &h.controller;
    ctrl.update_settings(UiAppSettingsPatch {
        selected_model_id: Some("parakeet-v3".into()),
        dictation_languages: Some(vec!["en".into(), "es".into()]),
        active_language: Some("en".into()),
        streaming_enabled: Some(false),
        echo_cancellation: Some(false),
        cleanup_enabled: Some(false),
        auto_paste: Some(false),
        copy_to_clipboard: Some(true),
        ..Default::default()
    })
    .unwrap();
    let (send, calls) = mpsc::channel();
    h.speech.set_responder(move |pcm, opts| {
        let text = if pcm.len() > MAX_WINDOW_SAMPLES {
            "whole"
        } else if pcm.len() >= 24 * 16000 {
            "early"
        } else {
            "tail"
        };
        send.send((pcm.to_vec(), opts.language.clone())).unwrap();
        Ok(Transcript {
            text: text.into(),
            ..Default::default()
        })
    });
    let next = || {
        calls
            .recv_timeout(Duration::from_secs(10))
            .expect("missing decode")
    };
    h.clipboard.write_text("unchanged").unwrap();
    ctrl.start_dictation().unwrap();
    let (early, lang) = next();
    assert_eq!(ctrl.get_dictation_state(), DictationState::Recording);
    assert!(ctrl.query_history(Default::default()).unwrap().is_empty());
    assert_eq!(
        h.clipboard.read_text().unwrap().as_deref(),
        Some("unchanged")
    );
    let entry = ctrl.stop_dictation().unwrap().entry.unwrap();
    assert_eq!(entry.raw_text, "early tail");
    let (tail, final_lang) = next();
    assert_eq!(lang, final_lang);
    let pcm =
        ow_audio::wav::read_wav_as_16k_mono_f32(Path::new(entry.audio_path.as_ref().unwrap()))
            .unwrap();
    let cut = split_window_point(&pcm);
    assert_eq!(early.len(), cut);
    assert_eq!(tail.len(), pcm.len() - cut);
    assert!(pcm[..cut] == early);
    assert!(pcm[cut..] == tail);
    assert!(tail.ends_with(&[0.; 8000]));
    assert_eq!(
        h.clipboard.read_text().unwrap().as_deref(),
        Some(entry.text.as_str())
    );
    assert_eq!(h.speech.transcribe_calls(), 2);

    // The second take changes language AFTER the early decode. The whole
    // saved file must reach the new language and replace every early word.
    ctrl.start_dictation().unwrap();
    let (_, before) = next();
    let prefs = ctrl.get_settings();
    assert_eq!(prefs.dictation_languages, ["en", "es"]);
    assert_eq!(before.as_deref(), Some("en"));
    assert_eq!(
        ctrl.cycle_dictation_language(),
        "es",
        "engine {} accepted {:?}",
        prefs.selected_model_id,
        prefs.language_options
    );
    let second = ctrl.stop_dictation().unwrap().entry.unwrap();
    let (whole, after) = next();
    assert_ne!(before, after);
    assert_eq!(second.raw_text, "whole");
    assert!(whole.len() > MAX_WINDOW_SAMPLES);
    assert_eq!(h.speech.transcribe_calls(), 4);
    assert_eq!(ctrl.query_history(Default::default()).unwrap().len(), 2);
    assert!(ctrl.busy_reasons().is_empty());
}

#[test]
fn incremental_dictation_with_preview_cancels_without_leaking_early_words() {
    use ow_platform::clipboard::ClipboardPort;
    let h = common::with_input(
        vec![],
        false,
        ow_audio::FakeAudioSource::Sine {
            freq_hz: 440.,
            amplitude: 0.35,
            duration_ms: 36000,
            sample_rate: 16000,
            channels: 1,
        },
        None,
    );
    h.audio.set_scripted_pacing(3200, Duration::from_millis(5));
    let ctrl = &h.controller;
    ctrl.update_settings(UiAppSettingsPatch {
        streaming_enabled: Some(true),
        echo_cancellation: Some(false),
        auto_paste: Some(true),
        copy_to_clipboard: Some(true),
        ..Default::default()
    })
    .unwrap();
    let (ready, started) = std::sync::mpsc::channel();
    h.speech.set_responder(move |pcm, _| {
        let text = if pcm.len() >= 24 * 16000 {
            ready.send(()).unwrap();
            "Early speech for the final result"
        } else {
            "Live preview"
        };
        Ok(Transcript {
            text: text.into(),
            ..Default::default()
        })
    });
    h.clipboard.write_text("original").unwrap();
    ctrl.start_dictation().unwrap();
    started.recv_timeout(Duration::from_secs(10)).unwrap();
    ctrl.cancel_dictation().unwrap();
    assert!(ctrl.stop_dictation().unwrap().entry.is_none());
    let events = h.emitter.events();
    assert!(events.iter().any(|(name, p)| {
        name == "dictation:preview"
            && p["text"]
                .as_str()
                .is_some_and(|s| s.contains("Live preview"))
    }));
    assert!(
        !events
            .iter()
            .any(|(_, p)| p.to_string().contains("Early speech"))
    );
    assert!(ctrl.query_history(Default::default()).unwrap().is_empty());
    assert_eq!(
        h.clipboard.read_text().unwrap().as_deref(),
        Some("original")
    );
    assert!(h.keys.actions().is_empty());
    assert!(ctrl.busy_reasons().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_recording_holds_until_save_cancel_or_refusal_and_recovers_before_audio() {
    use ow_engine::backend::FakeSpeechBackend;
    use ow_remote::{RemoteHostConfig, RemoteHostServer, tls::HostIdentity};
    use std::sync::Arc;

    async fn until(mut test: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !test() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("recording state did not settle");
    }

    // A take stops counting as a recording before the host finishes its request
    // or job, and the host refuses an update until those end too.
    fn idle(host: &RemoteHostServer) -> bool {
        let status = host.update_status();
        status.active_recordings == 0 && status.active_requests == 0 && status.active_jobs == 0
    }

    let speech = Arc::new(FakeSpeechBackend::ready());
    let identity = HostIdentity::generate("OpenWhisper", "Test PC").unwrap();
    let config = RemoteHostConfig::new("127.0.0.1:0".parse().unwrap(), "Test PC", identity);
    let host = RemoteHostServer::start(config, speech.clone())
        .await
        .unwrap();
    let code = "514179".to_string();
    host.code_pairing()
        .open_with_code(code.clone(), Duration::from_secs(60));
    let h = common::build_harness(vec![]);
    let c = &h.controller;
    c.request_remote_pair(format!("127.0.0.1:{}", host.port()), None, Some(code), None)
        .await
        .unwrap();
    let settings = c
        .update_settings(UiAppSettingsPatch {
            selected_backend: Some("remote".into()),
            streaming_enabled: Some(false),
            auto_paste: Some(true),
            cleanup_enabled: Some(false),
            ..Default::default()
        })
        .unwrap();
    assert!(settings.remote_connected);
    c.start_dictation().unwrap();
    until(|| host.update_status().active_recordings == 1).await;
    assert!(host.prepare_update().get("reason").is_some());
    assert_eq!(speech.transcribe_calls(), 0);
    c.cancel_dictation().unwrap();
    until(|| idle(&host)).await;
    assert!(c.query_history(Default::default()).unwrap().is_empty());

    let hold = host.prepare_update();
    let token = hold["token"].as_str().unwrap();
    c.start_dictation().unwrap();
    until(|| {
        h.emitter.events().iter().any(|(name, p)| {
            name == "toast"
                && p["message"]
                    .as_str()
                    .is_some_and(|s| s.contains("recording locally"))
        })
    })
    .await;
    assert_eq!(c.get_dictation_state(), DictationState::Recording);
    tokio::time::sleep(Duration::from_millis(110)).await;
    // The host was busy at start. Lifting the hold must not retroactively
    // authorize audio from the refused take.
    assert!(host.cancel_update(token));
    assert!(
        c.stop_dictation()
            .unwrap_err()
            .to_string()
            .contains("update")
    );
    let rows = c.query_history(Default::default()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].source, "failed_recording");
    assert!(Path::new(rows[0].audio_path.as_deref().unwrap()).is_file());
    assert_eq!(speech.transcribe_calls(), 0);

    speech.push_response(Ok(Transcript {
        text: "Recovered once".into(),
        ..Default::default()
    }));
    c.start_dictation().unwrap();
    until(|| host.update_status().active_recordings == 1).await;
    host.bump_engine_identity();
    host.engine_changed();
    until(|| host.update_status().reconnecting_recording && !c.get_runtime_status().ready).await;
    tokio::time::sleep(Duration::from_millis(110)).await;
    assert_eq!(speech.transcribe_calls(), 0);
    assert_eq!(
        c.stop_dictation().unwrap().entry.unwrap().raw_text,
        "Recovered once"
    );
    until(|| idle(&host)).await;
    assert!(!host.update_status().reconnecting_recording);
    assert_eq!(speech.transcribe_calls(), 1);
    assert!(h.keys.actions().is_empty());
    assert!(host.prepare_update().get("token").is_some());
    host.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the Python reference and its test dependencies"]
async fn remote_recording_on_python_handles_late_reply_reclaim_and_legacy_host() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let root = tempfile::tempdir().unwrap();
    let mut peer = Command::new(std::env::var_os("OW_QT_PYTHON").unwrap())
        .current_dir(root.path())
        .env("OPENWHISPER_DATA_DIR", root.path())
        .env("HOME", root.path())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONPATH", std::env::var_os("OW_QT_SOURCE").unwrap())
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../tools/parity/recording_peer.py"
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = BufReader::new(peer.stdout.take().unwrap()).lines();
    let hello: serde_json::Value = serde_json::from_str(&output.next().unwrap().unwrap()).unwrap();
    let mut command = |request: &str, response: &str| {
        writeln!(peer.stdin.as_mut().unwrap(), "{request}").unwrap();
        assert_eq!(
            output.next().expect("Python host exited").unwrap(),
            response
        );
    };
    let h = common::build_harness(vec![]);
    let c = std::sync::Arc::new(h.controller);
    c.request_remote_pair(
        format!("127.0.0.1:{}", hello["port"]),
        None,
        Some(hello["code"].as_str().unwrap().to_owned()),
        None,
    )
    .await
    .unwrap();
    c.update_settings(UiAppSettingsPatch {
        selected_backend: Some("remote".into()),
        streaming_enabled: Some(false),
        auto_paste: Some(false),
        cleanup_enabled: Some(false),
        ..Default::default()
    })
    .unwrap();
    c.update_settings(UiAppSettingsPatch {
        cancel_hotkey: Some("kp -".into()),
        ..Default::default()
    })
    .unwrap();
    c.start_remote_link_watch();
    c.start_dictation().unwrap();
    command("started", "pending");
    c.cancel_dictation().unwrap();
    c.start_dictation().unwrap();
    command("restarted", "reclaimed");
    let first = c.stop_dictation().unwrap().entry.unwrap();
    assert!(first.raw_text.starts_with("heard "));
    let stats = first.dictation_stats.unwrap();
    assert_eq!(stats.remote_host.as_deref(), Some("Python recorder"));
    assert_eq!(stats.requests, 1);
    assert!(stats.transcription_ms >= 2450);
    assert!(stats.network_ms.unwrap() + stats.host_ms.unwrap() + 2400 <= stats.transcription_ms);
    assert!(stats.file_size_bytes.unwrap() > 44);
    let events = h.emitter.events();
    assert!(events.iter().any(|(name, v)| name == "remote:activity"
        && v["busy"] == true
        && v["waitingForRoom"] == true));
    assert!(
        events
            .iter()
            .any(|(name, v)| name == "openwhisper://history-added"
                && v["dictationStats"]["transcriptionMs"] == stats.transcription_ms)
    );
    command("saved", "ready");
    let runtime = c.hotkey_runtime();
    runtime.start(c.clone());
    c.start_dictation().unwrap();
    tokio::time::sleep(Duration::from_millis(110)).await;
    let worker = c.clone();
    let stop = tokio::task::spawn_blocking(move || worker.stop_dictation());
    command("stop", "decoding");
    let subtract = ow_platform::hotkeys::win32_vk_to_key_name(0x6d).unwrap();
    let pressed_at = std::time::Instant::now();
    for (pressed, timestamp_secs) in [(true, 1.), (false, 1.1)] {
        assert!(
            h.hotkeys
                .inject_event(ow_platform::hotkeys::RawInputEvent::Key {
                    key: subtract.clone(),
                    pressed,
                    injected: false,
                    extra_info: 0,
                    timestamp_secs,
                })
                .swallow
        );
    }
    let canceled = tokio::time::timeout(Duration::from_secs(2), stop)
        .await
        .expect("Num Minus must stop waiting before the host replies")
        .unwrap()
        .unwrap();
    eprintln!(
        "Num Minus released the Python decode wait in {:?}",
        pressed_at.elapsed()
    );
    command("canceled", "released");
    runtime.stop(&c);
    assert!(canceled.entry.is_none());
    assert_eq!(c.query_history(Default::default()).unwrap().len(), 1);
    c.start_dictation().unwrap();
    tokio::time::sleep(Duration::from_millis(110)).await;
    assert!(
        c.stop_dictation()
            .unwrap()
            .entry
            .unwrap()
            .raw_text
            .starts_with("heard ")
    );
    command("next", "reload");
    {
        use ow_platform::clipboard::ClipboardPort;
        c.update_settings(UiAppSettingsPatch {
            auto_paste: Some(true),
            copy_to_clipboard: Some(true),
            ..Default::default()
        })
        .unwrap();
        h.clipboard.write_text("untouched").unwrap();
        let before = h.keys.actions().len();
        c.start_dictation().unwrap();
        tokio::time::sleep(Duration::from_millis(110)).await;
        let recovered = c.stop_dictation().unwrap().entry.unwrap();
        assert!(recovered.raw_text.starts_with("heard "));
        assert_eq!(h.keys.actions().len(), before);
        assert_eq!(
            h.clipboard.read_text().unwrap().as_deref(),
            Some("untouched")
        );
        c.update_settings(UiAppSettingsPatch {
            auto_paste: Some(false),
            copy_to_clipboard: Some(false),
            ..Default::default()
        })
        .unwrap();
    }
    command("recovered", "legacy");
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let status = c.get_runtime_status();
            if status.ready && status.loaded_model_id.as_deref() == Some("legacy-python-model") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap();
    c.start_dictation().unwrap();
    tokio::time::sleep(Duration::from_millis(110)).await;
    let legacy = c.stop_dictation().unwrap().entry.unwrap();
    assert!(legacy.raw_text.starts_with("heard "));
    let stats = legacy.dictation_stats.unwrap();
    assert_eq!(stats.requests, 1);
    assert!(stats.host_ms.is_none() && stats.network_ms.is_none());
    assert_eq!(c.query_history(Default::default()).unwrap().len(), 4);
    writeln!(peer.stdin.as_mut().unwrap(), "finished").unwrap();
    assert!(peer.wait().unwrap().success());
}

#[test]
fn diagnostic_timings_separate_results_pastes_restoration_and_cancellation() {
    use ow_platform::diagnostics::{Diagnostics, METRICS_NAME, read_bounded_json};
    let h = common::build_harness(vec![]);
    let log_dir = h.controller.paths().log_dir.clone();
    let capture = Diagnostics::start(log_dir.clone());
    let c = h.controller.with_diagnostics(capture.clone());
    let take = |paste, fail| {
        c.update_settings(UiAppSettingsPatch {
            auto_paste: Some(paste),
            restore_clipboard: Some(true),
            copy_to_clipboard: Some(true),
            cleanup_enabled: Some(false),
            streaming_enabled: Some(false),
            ..Default::default()
        })
        .unwrap();
        if fail {
            h.keys.fail_next("private paste target")
        }
        h.speech.push_response(Ok(Transcript {
            text: "private transcript".into(),
            ..Default::default()
        }));
        c.start_dictation().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let start = std::time::Instant::now();
        let reply = c.stop_dictation();
        assert_eq!(reply.unwrap().entry.unwrap().text, "private transcript");
        start.elapsed()
    };
    use ow_platform::clipboard::ClipboardPort;
    h.clipboard.write_text("initial clipboard").unwrap();
    let elapsed = take(true, false);
    take(false, false);
    h.clipboard.write_text("unrelated copy").unwrap();
    take(true, true);
    assert_eq!(
        h.clipboard.read_text().unwrap().as_deref(),
        Some("private transcript")
    );
    assert!(h.clipboard.read_marker().unwrap().is_none());
    c.start_dictation().unwrap();
    c.cancel_dictation().unwrap();
    c.cancel_dictation().unwrap();
    c.shutdown();
    c.shutdown();
    assert!(capture.close());
    let metrics = read_bounded_json(&log_dir.join(METRICS_NAME)).unwrap();
    assert!(!metrics.to_string().contains("private"));
    for (key, count) in [
        ("stop_to_result_s", 3),
        ("captured_frames", 3),
        ("dropped_frames", 3),
        ("stop_to_paste_s", 1),
        ("result_to_paste_s", 1),
        ("clipboard_stage_s", 1),
        ("cancel_s", 1),
        ("shutdown_s", 1),
    ] {
        assert_eq!(
            metrics[key].as_array().unwrap().len(),
            count,
            "{key}: {metrics}"
        );
    }
    let first = |key: &str| metrics[key][0].as_f64().unwrap();
    assert!(first("captured_frames") > 0.);
    assert!(first("dropped_frames") == 0.);
    assert!(first("clipboard_stage_s") <= first("result_to_paste_s"));
    assert!(
        first("stop_to_result_s") + first("result_to_paste_s") <= first("stop_to_paste_s") + 1e-9
    );
    let restore = ow_platform::clipboard::DEFAULT_RESTORE_DELAY_MS;
    assert!(elapsed.as_secs_f64() - first("stop_to_paste_s") < restore as f64 / 1000.);
    eprintln!(
        "Paste dispatched in {:.2} ms, complete in {:.2} ms",
        first("stop_to_paste_s") * 1000.,
        elapsed.as_secs_f64() * 1000.
    );
}

#[test]
fn deferred_clipboard_restore_respects_new_copies_and_flushes_at_shutdown() {
    use ow_platform::clipboard::ClipboardPort;
    let h = common::build_harness(vec![]);
    let c = &h.controller;
    c.update_settings(UiAppSettingsPatch {
        auto_paste: Some(true),
        restore_clipboard: Some(true),
        streaming_enabled: Some(false),
        cleanup_enabled: Some(false),
        ..Default::default()
    })
    .unwrap();
    let take = |text: &str| {
        h.speech.push_response(Ok(Transcript {
            text: text.into(),
            ..Default::default()
        }));
        c.start_dictation().unwrap();
        std::thread::sleep(Duration::from_millis(150));
        c.stop_dictation().unwrap();
        assert_eq!(c.get_dictation_state(), DictationState::Idle);
        assert_eq!(h.clipboard.read_text().unwrap().as_deref(), Some(text));
    };
    h.clipboard.write_text("initial clipboard").unwrap();
    take("First take.");
    h.clipboard.simulate_external_copy("new copy");
    std::thread::sleep(Duration::from_millis(350));
    assert_eq!(
        h.clipboard.read_text().unwrap().as_deref(),
        Some("new copy")
    );
    take("Second take.");
    take("Third take.");
    c.shutdown();
    assert_eq!(
        h.clipboard.read_text().unwrap().as_deref(),
        Some("new copy")
    );
}

#[test]
fn final_history_failure_does_not_prevent_or_repeat_paste() {
    use ow_platform::clipboard::ClipboardPort;
    let temp = tempfile::tempdir().unwrap();
    let paths = common::make_test_paths(temp.path());
    let db = ow_db::Database::open(paths.database_file()).unwrap();
    db.with_conn(|conn| {
        conn.execute_batch(
            "CREATE TRIGGER reject_final BEFORE UPDATE OF raw_text ON transcription_history
             WHEN NEW.raw_text <> '' BEGIN SELECT RAISE(FAIL, 'test final write failed'); END;",
        )?;
        Ok(())
    })
    .unwrap();
    drop(db);
    let audio = ow_audio::FakeAudioBackend::scripted(ow_audio::FakeAudioSource::Sine {
        freq_hz: 440.0,
        amplitude: 0.35,
        duration_ms: 400,
        sample_rate: 16000,
        channels: 1,
    });
    let h = common::with_test_profile(temp, vec![], false, std::sync::Arc::new(audio), None);
    let c = &h.controller;
    c.update_settings(UiAppSettingsPatch {
        auto_paste: Some(true),
        cleanup_enabled: Some(false),
        streaming_enabled: Some(false),
        ..Default::default()
    })
    .unwrap();
    h.speech.push_response(Ok(Transcript {
        text: "delivered once".into(),
        ..Default::default()
    }));
    c.start_dictation().unwrap();
    std::thread::sleep(Duration::from_millis(120));
    let error = c.stop_dictation().unwrap_err().to_string();
    assert!(error.contains("test final write failed"), "{error}");
    assert_eq!(c.get_dictation_state(), DictationState::Idle);
    assert_eq!(h.keys.actions().len(), 1);
    assert_eq!(
        h.clipboard.read_text().unwrap().as_deref(),
        Some("delivered once")
    );
    assert!(
        !h.emitter
            .events()
            .iter()
            .any(|(name, _)| name == "openwhisper://history-added")
    );
    assert_eq!(c.query_history(Default::default()).unwrap().len(), 1);
}

mod walkthrough_writing {
    use super::{DictationState, Duration, SMALL_SHOT, UiAppSettingsPatch, common};
    use openwhisper_app_lib::controller::AppController;
    use ow_ai::agents::{
        AgentModel, InstalledAgent, InstalledAgentRunner, PassOutcome, PassRequest,
    };
    use ow_ai::error::CancelToken;
    use ow_platform::clipboard::ClipboardPort;
    use std::sync::{Arc, Mutex, mpsc};

    struct WaitingAgent {
        started: mpsc::Sender<CancelToken>,
        release: Option<Mutex<mpsc::Receiver<()>>>,
    }

    #[async_trait::async_trait]
    impl InstalledAgentRunner for WaitingAgent {
        async fn probe(&self, _: &str) -> Option<InstalledAgent> {
            None
        }
        async fn list_models(&self, _: &str) -> Vec<AgentModel> {
            Vec::new()
        }
        async fn run_pass(&self, _: PassRequest) -> PassOutcome {
            panic!("expected document pass")
        }
        async fn run_document_pass(
            &self,
            request: PassRequest,
            _: Vec<std::path::PathBuf>,
        ) -> PassOutcome {
            self.started.send(request.cancel).unwrap();
            if let Some(release) = &self.release {
                // Simulate a synchronous provider which returns success after stop.
                release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
            } else {
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
            PassOutcome {
                ok: true,
                text: "# Too late".into(),
                error: String::new(),
                usage: serde_json::Value::Null,
                canceled: false,
            }
        }
    }

    fn wait_for_agent(
        c: &AppController,
        release: Option<mpsc::Receiver<()>>,
    ) -> mpsc::Receiver<CancelToken> {
        let (started, rx) = mpsc::channel();
        c.set_installed_agent_runner(Some(Arc::new(WaitingAgent {
            started,
            release: release.map(Mutex::new),
        })));
        rx
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn numpad_cancel_targets_dictation_before_the_automatic_writer() {
        use ow_platform::hotkeys::RawInputEvent;

        let h = common::build_harness(vec![]);
        let c = Arc::new(h.controller);
        c.update_settings(UiAppSettingsPatch {
            cancel_hotkey: Some("kp -".into()),
            walkthrough_ai_writeup: Some(true),
            walkthrough_default_export: Some("pdf".into()),
            ..Default::default()
        })
        .unwrap();
        let hotkeys = c.hotkey_runtime();
        hotkeys.start(c.clone());
        let press = |time: f64| {
            for pressed in [true, false] {
                let result = h.hotkeys.inject_event(RawInputEvent::Key {
                    key: ow_platform::hotkeys::win32_vk_to_key_name(0x6d).unwrap(),
                    pressed,
                    timestamp_secs: time + if pressed { 0. } else { 0.05 },
                    injected: false,
                    extra_info: 0,
                });
                assert!(result.swallow);
            }
        };
        let started = wait_for_agent(&c, None);
        let id = c
            .start_interactive_walkthrough("Guide".into(), false, Some("Walkthrough".into()))
            .unwrap()
            .id;
        c.capture_walkthrough_shot(&id, Some(SMALL_SHOT)).unwrap();
        let worker = {
            let c = Arc::clone(&c);
            std::thread::spawn(move || c.stop_interactive_walkthrough(&id))
        };
        let token = started.recv_timeout(Duration::from_secs(10)).unwrap();
        c.start_dictation().unwrap();
        press(1.);
        tokio::time::timeout(Duration::from_secs(3), async {
            while c.get_dictation_state() != DictationState::Idle {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(!token.is_cancelled());
        press(2.);
        tokio::time::timeout(Duration::from_secs(3), token.cancelled())
            .await
            .unwrap();
        let saved = worker.join().unwrap().unwrap().unwrap();
        assert_eq!(saved.active_writeup_version, Some(1));
        assert_eq!(saved.copied, Some(true));
        assert!(h.emitter.events().iter().any(|(name, value)| {
            name == "toast"
                && value["tone"] == "info"
                && value["message"]
                    .as_str()
                    .is_some_and(|text| text.contains("write-up canceled"))
        }));
        hotkeys.stop(&c);
    }

    #[test]
    fn automatic_stop_preserves_spoken_delivery_and_a_parallel_dictation() {
        let h = common::build_harness(vec![]);
        let c = Arc::new(h.controller);
        c.update_settings(UiAppSettingsPatch {
            walkthrough_ai_writeup: Some(true),
            walkthrough_default_export: Some("pdf".into()),
            ..Default::default()
        })
        .unwrap();
        let (release, rx) = mpsc::channel();
        let started = wait_for_agent(&c, Some(rx));
        let id = c
            .start_interactive_walkthrough("Guide".into(), false, Some("Walkthrough".into()))
            .unwrap()
            .id;
        c.capture_walkthrough_shot(&id, Some(SMALL_SHOT)).unwrap();
        let worker = {
            let (c, id) = (Arc::clone(&c), id.clone());
            std::thread::spawn(move || c.stop_interactive_walkthrough(&id))
        };
        let token = started.recv_timeout(Duration::from_secs(10)).unwrap();
        let writing = c.walkthrough_writing().unwrap();
        assert!(writing.automatic && !writing.stopping);
        assert!(c.busy_reasons().contains(&"a Walkthrough write-up"));
        assert_eq!(writing.id, id);
        assert!(c.start_walkthrough("Another".into()).is_err());
        assert!(c.walkthrough_ready().is_none());
        c.start_dictation().unwrap();
        assert!(c.cancel_walkthrough_writeup(&id, &writing.operation));
        assert!(c.cancel_walkthrough_writeup(&id, &writing.operation));
        assert!(token.is_cancelled());
        assert_eq!(c.get_dictation_state(), DictationState::Recording);
        c.cancel_dictation().unwrap();
        release.send(()).unwrap();
        let detail = worker.join().unwrap().unwrap().unwrap();
        assert_eq!(detail.copied, Some(true));
        assert_eq!(detail.active_writeup_version, Some(1));
        let folder = c.paths().walkthroughs_dir.join(&id);
        assert_eq!(h.clipboard.files(), [folder.join(ow_walkthrough::PDF_NAME)]);
        assert!(folder.join("shot-1.png").is_file());
        assert!(!folder.join(ow_walkthrough::WRITE_UP_PDF_NAME).exists());
        assert!(c.walkthrough_writing().is_none());
        assert!(!c.busy_reasons().contains(&"a Walkthrough write-up"));
        let card = c.walkthrough_ready().unwrap();
        assert!(!card.written_up);
        assert_eq!(card.write_up_error.as_deref(), Some("canceled"));

        let events = h.emitter.events();
        let writing: Vec<_> = events
            .iter()
            .enumerate()
            .filter(|(_, (name, _))| name == "walkthrough:writing")
            .collect();
        let split = writing
            .iter()
            .position(|(_, (_, value))| value.is_null())
            .unwrap();
        assert!(
            writing[..split]
                .iter()
                .all(|(_, (_, value))| value["section"].is_object())
        );
        let writing = &writing[split + 1..];
        assert_eq!(writing.len(), 3);
        let saved = events
            .iter()
            .position(|(name, p)| name == "walkthrough:updated" && p["status"] == "ready")
            .unwrap();
        let delivered = events
            .iter()
            .position(|(name, _)| name == "walkthrough:ready")
            .unwrap();
        assert!(writing[0].0 < saved && saved < writing[1].0 && delivered < writing[2].0);
        assert_eq!(writing[1].1.1["stopping"], true);
        assert!(writing[2].1.1.is_null());
        let completed: Vec<_> = events
            .iter()
            .filter(|(name, p)| {
                name == "openwhisper://event" && p["type"] == "walkthrough.writeup_completed"
            })
            .collect();
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].1["data"]["ok"], false);
        assert_eq!(completed[0].1["data"]["error"], "canceled");
    }

    #[test]
    fn manual_retry_rejects_stale_stops_and_leaves_saved_versions_and_clipboard_alone() {
        let h = common::build_harness(vec![]);
        let c = Arc::new(h.controller);
        let id = c.start_walkthrough("Manual".into()).unwrap().id;
        c.capture_walkthrough_shot(&id, Some(SMALL_SHOT)).unwrap();
        let saved = c.stop_walkthrough(&id).unwrap().unwrap();
        h.clipboard.simulate_external_copy("keep");
        for operation in ["first", "retry"] {
            let started = wait_for_agent(&c, None);
            let worker = {
                let (c, id) = (Arc::clone(&c), id.clone());
                std::thread::spawn(move || {
                    c.generate_walkthrough_writeup_with_operation(
                        &id,
                        "Default".into(),
                        None,
                        operation.into(),
                    )
                })
            };
            let token = started.recv_timeout(Duration::from_secs(10)).unwrap();
            let writing = c.walkthrough_writing().unwrap();
            assert_eq!(writing.operation, operation);
            assert!(!writing.automatic);
            assert!(!c.cancel_walkthrough_writeup("other", operation));
            assert!(
                c.generate_walkthrough_writeup(&id, "Default".into(), None)
                    .is_err()
            );
            if operation == "first" {
                assert!(c.cancel_walkthrough_writeup(&id, operation));
            } else {
                assert!(!c.cancel_walkthrough_writeup(&id, "first"));
                assert!(!token.is_cancelled());
                let _ = c.shutdown();
            }
            assert!(token.is_cancelled());
            assert_eq!(worker.join().unwrap().unwrap_err().to_string(), "canceled");
            assert!(c.walkthrough_writing().is_none());
            assert!(c.walkthrough_ready().is_none());
            assert_eq!(
                c.get_walkthrough_detail(&id).unwrap().writeup_versions,
                saved.writeup_versions
            );
            assert_eq!(h.clipboard.read_text().unwrap().as_deref(), Some("keep"));
        }
    }

    #[test]
    fn failure_reports_a_bounded_reason_and_keeps_the_full_message_on_the_card() {
        let h = common::build_harness(vec![]);
        let c = Arc::new(h.controller);
        c.update_settings(UiAppSettingsPatch {
            walkthrough_ai_writeup: Some(true),
            ..Default::default()
        })
        .unwrap();
        let runner = Arc::new(ow_ai::agents::FakeAgentRunner::new());
        let reason = "é".repeat(220);
        runner.push_outcome(PassOutcome {
            ok: false,
            text: String::new(),
            error: reason.clone(),
            usage: serde_json::Value::Null,
            canceled: false,
        });
        c.set_installed_agent_runner(Some(runner));
        let id = c
            .start_interactive_walkthrough("Guide".into(), false, Some("Walkthrough".into()))
            .unwrap()
            .id;
        c.capture_walkthrough_shot(&id, Some(SMALL_SHOT)).unwrap();
        let saved = c.stop_interactive_walkthrough(&id).unwrap().unwrap();
        assert_eq!(saved.copied, Some(true));
        assert_eq!(c.walkthrough_ready().unwrap().write_up_error, Some(reason));
        assert!(h.emitter.events().iter().any(|(name, p)| {
            name == "openwhisper://event"
                && p["type"] == "walkthrough.writeup_completed"
                && p["data"]["ok"] == false
                && p["data"]["error"] == "é".repeat(200)
        }));
    }
}

/// Deliver the simulated narration as soon as recording starts. A busy computer can stretch the
/// usual pause between blocks until a screenshot follows too little speech to transcribe.
fn all_narration_at_once(h: &common::TestHarness) {
    h.audio.set_scripted_pacing(320, Duration::ZERO);
}

fn finished_paste_fixture(h: &common::TestHarness, agent: bool, auto: bool) -> std::path::PathBuf {
    let c = &h.controller;
    all_narration_at_once(h);
    c.update_settings(UiAppSettingsPatch {
        walkthrough_default_export: Some(if agent { "agent_task" } else { "pdf" }.into()),
        auto_paste: Some(auto),
        ..Default::default()
    })
    .unwrap();
    let id = c.start_walkthrough("Guide".into()).unwrap().id;
    std::thread::sleep(Duration::from_millis(120));
    c.capture_walkthrough_shot(&id, None).unwrap();
    h.speech.push_response(Ok(Transcript {
        text: "Step one".into(),
        ..Default::default()
    }));
    h.focus.set_current(Some(ow_platform::focus::FocusSnapshot {
        app_id: "chat".into(),
        pid: 33,
        window_handle: Some("chat-window".into()),
        ..Default::default()
    }));
    let saved = c.stop_interactive_walkthrough(&id).unwrap().unwrap();
    assert_eq!(saved.copied, Some(true));
    c.paths().walkthroughs_dir.join(id)
}

#[test]
fn walkthrough_agent_mode_auto_pastes_only_when_requested_and_respects_new_copies() {
    use ow_platform::clipboard::ClipboardPort;
    let h = common::build_harness(vec![]);
    let folder = finished_paste_fixture(&h, true, false);
    let card = h.controller.walkthrough_ready().unwrap();
    assert_eq!(card.export_format, "agent_task");
    assert_eq!(card.copied, Some(true));
    assert!(!card.paste_pending);
    assert!(card.paste_status.is_none());
    let events = h.emitter.events();
    let ready = events
        .iter()
        .position(|(name, _)| name == "walkthrough:ready")
        .unwrap();
    let saved = events[..ready]
        .iter()
        .position(|(name, ev)| name == "walkthrough:updated" && ev["status"] == "ready")
        .unwrap();
    // The desktop brings its window back once the microphone stops, not when the text is ready.
    assert!(
        events[..saved]
            .iter()
            .any(|(name, ev)| name == "walkthrough:stopped" && ev["walkthroughId"] == card.id)
    );
    let payload = &events[ready].1;
    assert_eq!(payload["id"], card.id);
    assert_eq!(payload["version"], 1);
    assert_eq!(payload["shotCount"], 1);
    assert_eq!(payload["copied"], true);
    assert_eq!(payload["pastePending"], false);
    assert!(payload.get("pdf").is_none());
    assert!(!payload.to_string().contains("Step one"));
    assert!(h.keys.actions().is_empty());
    assert!(h.clipboard.files().is_empty());
    let prompt = h.clipboard.read_text().unwrap().unwrap();
    assert!(prompt.contains("carry out the tasks and changes"));
    assert!(prompt.contains(folder.file_name().unwrap().to_str().unwrap()));

    let h = common::build_harness(vec![]);
    let folder = finished_paste_fixture(&h, true, true);
    assert!(
        h.emitter.events().iter().any(|(name, payload)| {
            name == "walkthrough:ready" && payload["pastePending"] == true
        })
    );
    assert_eq!(h.clipboard.files(), [folder.join(ow_walkthrough::PDF_NAME)]);
    assert_eq!(h.keys.actions().len(), 1);
    h.clipboard.simulate_external_copy("new copy");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !h.emitter.events().iter().any(|(name, p)| {
        name == "toast"
            && p["message"]
                .as_str()
                .is_some_and(|m| m.contains("clipboard changed"))
    }) {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(h.keys.actions().len(), 1);
    assert_eq!(h.clipboard.read_text().unwrap().unwrap(), "new copy");
    let card = h.controller.walkthrough_ready().unwrap();
    assert!(!card.paste_pending);
    assert!(card.paste_status.unwrap().contains("clipboard changed"));
}

#[test]
fn record_notes_require_a_local_row_and_preserve_the_author_and_references() {
    use ow_db::history::RecordAnnotationEdit;
    use ow_db::meetings::NewMeeting;
    use ow_db::refs::RecordKind;
    use ow_db::{AnnotationInput, ExternalRef, HistoryRepository, NewHistoryEntry};

    let h = common::build_harness(vec![]);
    let c = &h.controller;
    let repo = HistoryRepository::new(c.database().clone());
    let local = repo
        .insert(NewHistoryEntry {
            raw_text: "Keep my words.".into(),
            ..Default::default()
        })
        .unwrap();
    let imported = repo
        .insert(NewHistoryEntry {
            raw_text: "A paired record".into(),
            metadata_json: Some(r#"{"origin_device_id":"peer"}"#.into()),
            ..Default::default()
        })
        .unwrap();
    let meeting = c
        .meetings_repo()
        .create(NewMeeting {
            title: "Team meeting".into(),
            status: Some("completed".into()),
            ..Default::default()
        })
        .unwrap();
    let url = "https://example.invalid/1";
    let save = || RecordAnnotationEdit::Save {
        summary: "Next steps".into(),
        notes: "Follow up".into(),
        tags: vec!["work".into()],
    };
    for (kind, key, id) in [
        (RecordKind::Transcription, "transcription", &local.id),
        (RecordKind::Meeting, "meeting", &meeting.id),
    ] {
        repo.save_annotation(
            key,
            id,
            AnnotationInput {
                author: Some("Assistant".into()),
                external_refs: vec![ExternalRef {
                    system: "tasks".into(),
                    id: "1".into(),
                    url: Some(url.into()),
                    label: None,
                }],
                ..Default::default()
            },
        )
        .unwrap();
        let first = c.record_annotation(kind, id, None).unwrap().unwrap();
        assert_eq!(first.external_refs.len(), 1);
        if kind == RecordKind::Transcription {
            assert!(
                c.get_history_entry(id)
                    .unwrap()
                    .unwrap()
                    .annotations
                    .is_some()
            );
        }
        let saved = c
            .record_annotation(kind, id, Some(save()))
            .unwrap()
            .unwrap();
        assert_eq!(saved.author, first.author);
        assert_eq!(saved.external_refs, first.external_refs);
        assert_eq!(saved.tags, ["work"]);
        if kind == RecordKind::Meeting {
            let cards = c.meeting_sidebar_cards(false, 100, 0).unwrap();
            let json = serde_json::to_value(&cards).unwrap();
            assert_eq!(json[0]["agentBadge"]["summary"], "Next steps");
            assert_eq!(json[0]["agentBadge"]["linkCount"], 1);
            assert!(json[0]["agentBadge"].get("notes").is_none());
            assert!(!json.to_string().contains("Follow up"));
            assert!(!json.to_string().contains(url));
        } else {
            let search = |needle: &str| {
                c.history_sidebar_cards(openwhisper_app_lib::controller::UiHistoryQuery {
                    search: Some(needle.into()),
                    limit: Some(1),
                    ..Default::default()
                })
                .unwrap()
            };
            for query in ["next steps", "work", "R-001", "record 1", "#dict001"] {
                let cards = search(query);
                assert_eq!(cards.len(), 1, "{query}");
                let json = serde_json::to_value(&cards).unwrap();
                assert_eq!(json[0]["id"], local.id);
                assert_eq!(json[0]["agentBadge"]["summary"], "Next steps");
                assert_eq!(json[0]["agentBadge"]["linkCount"], 1);
                assert!(!json.to_string().contains("Follow up"));
                assert!(!json.to_string().contains(url));
            }
            for query in ["Follow up", url, "upload 1", "next%", "w_rk"] {
                assert!(search(query).is_empty(), "{query}");
            }
        }
        assert_eq!(c.record_annotation(kind, id, None).unwrap(), Some(saved));
        assert!(
            c.open_record_reference(kind, id, "file:///private")
                .is_err()
        );
        assert!(
            c.open_record_reference(kind, id, "https://example.invalid/2")
                .is_err()
        );
        c.open_record_reference(kind, id, url).unwrap();
        c.record_annotation(kind, id, Some(RecordAnnotationEdit::Clear))
            .unwrap();
        assert!(c.record_annotation(kind, id, None).unwrap().is_none());
        assert!(c.open_record_reference(kind, id, url).is_err());
    }
    let original = c.get_history_entry(&local.id).unwrap().unwrap();
    assert_eq!(original.text, "Keep my words.");
    assert!(original.annotations.is_none());
    for id in [imported.id.as_str(), "deleted"] {
        for edit in [None, Some(save()), Some(RecordAnnotationEdit::Clear)] {
            assert!(
                c.record_annotation(RecordKind::Transcription, id, edit)
                    .is_err()
            );
        }
    }
}

#[test]
fn walkthrough_library_finds_spoken_terms_and_preserves_agent_links_on_edit() {
    use ow_db::history::RecordAnnotationEdit;
    use ow_db::{AnnotationInput, ExternalRef, HistoryRepository};

    let h = common::build_harness(vec![]);
    finished_paste_fixture(&h, false, false);
    let c = &h.controller;
    let id = c.walkthrough_ready().unwrap().id;
    for query in ["", "Guide", "One   GUIDE step", "#1", "wt-001", "W-001"] {
        let matches = c.search_walkthroughs(query);
        assert_eq!(matches.len(), 1, "{query}");
        assert_eq!(matches[0].id, id);
    }
    assert!(c.search_walkthroughs("guide nonexistent").is_empty());
    let repo = HistoryRepository::new(c.database().clone());
    let link = ExternalRef {
        system: "tasks".into(),
        id: "1".into(),
        url: Some("https://example.invalid/task/1".into()),
        label: None,
    };
    let input = AnnotationInput {
        author: Some("Agent".into()),
        external_refs: vec![link.clone()],
        ..Default::default()
    };
    repo.save_annotation("walkthrough", &id, input).unwrap();
    let save = || RecordAnnotationEdit::Save {
        summary: "Next steps".into(),
        notes: "Do not include in published files".into(),
        tags: vec!["work".into()],
    };
    let saved = c
        .walkthrough_annotation(&id, Some(save()))
        .unwrap()
        .unwrap();
    assert_eq!(saved.external_refs, vec![link]);
    assert_eq!(saved.author.as_deref(), Some("Agent"));
    assert_eq!(saved.tags, ["work"]);
    assert!(
        c.open_walkthrough_reference(&id, "file:///missing")
            .is_err()
    );
    assert!(
        c.open_walkthrough_reference(&id, "https://example.invalid/changed")
            .is_err()
    );
    c.open_walkthrough_reference(&id, "https://example.invalid/task/1")
        .unwrap();
    assert_eq!(c.walkthrough_annotation(&id, None).unwrap(), Some(saved));
    assert!(c.search_walkthroughs("published files").is_empty());
    let cards = c.walkthrough_sidebar_cards("Guide next work");
    assert_eq!(cards.len(), 1);
    let json = serde_json::to_value(&cards).unwrap();
    assert_eq!(json[0]["agentBadge"]["tags"][0], "work");
    assert_eq!(json[0]["agentBadge"]["linkCount"], 1);
    assert!(!json.to_string().contains("Do not include"));
    assert!(!json.to_string().contains("example.invalid"));
    c.walkthrough_annotation(&id, Some(RecordAnnotationEdit::Clear))
        .unwrap();
    assert!(c.search_walkthroughs("Next steps").is_empty());
    assert!(c.walkthrough_annotation(&id, None).unwrap().is_none());
    c.walkthrough_annotation(&id, Some(save())).unwrap();
    c.delete_walkthrough(&id).unwrap();
    assert!(c.walkthrough_annotation(&id, Some(save())).is_err());
    assert!(repo.get_annotation("walkthrough", &id).unwrap().is_none());
}

#[test]
fn walkthrough_card_ignores_cancel_and_stale_dismissal_and_clears_on_delete() {
    let h = common::build_harness(vec![]);
    let c = &h.controller;
    let id = c.start_walkthrough("Canceled".into()).unwrap().id;
    assert!(c.cancel_walkthrough(&id).unwrap());
    assert!(h.emitter.events().iter().any(|(name, ev)| {
        name == "walkthrough:removed" && ev["ids"][0] == id && ev["discarded"] == true
    }));
    assert!(c.walkthrough_ready().is_none());
    finished_paste_fixture(&h, false, false);
    let old = c.walkthrough_ready().unwrap();
    assert!(!c.dismiss_walkthrough_ready(&old.id, old.version + 1));
    assert!(c.dismiss_walkthrough_ready(&old.id, old.version));
    assert!(c.walkthrough_ready().is_none());
    let id = c.start_walkthrough("Next".into()).unwrap().id;
    c.capture_walkthrough_shot(&id, None).unwrap();
    h.clipboard.fail_next_write("busy");
    c.stop_interactive_walkthrough(&id).unwrap().unwrap();
    let next = c.walkthrough_ready().unwrap();
    assert_eq!(next.id, id);
    assert_eq!(next.copied, Some(false));
    assert!(!c.dismiss_walkthrough_ready(&old.id, old.version));
    assert_eq!(c.walkthrough_ready(), Some(next));
    assert!(c.delete_walkthrough(&id).unwrap());
    assert!(h.emitter.events().iter().any(|(name, ev)| {
        name == "walkthrough:removed" && ev["ids"][0] == id && ev["discarded"] != true
    }));
    assert!(c.walkthrough_ready().is_none());
}

#[tokio::test]
async fn walkthrough_paste_shortcut_finds_latest_writeup_and_preserves_normal_paste() {
    use ow_platform::autopaste::RecordedKeyAction::Paste;
    use ow_platform::clipboard::ClipboardPort;
    use ow_platform::hotkeys::RawInputEvent;
    use std::fs;
    let h = common::build_harness(vec![]);
    let folder = finished_paste_fixture(&h, false, false);
    assert!(h.keys.actions().is_empty());
    let pdf = folder.join(ow_walkthrough::WRITE_UP_PDF_NAME);
    fs::copy(folder.join(ow_walkthrough::PDF_NAME), &pdf).unwrap();
    fs::write(
        folder.join(ow_walkthrough::WRITE_UP_MARKDOWN_NAME),
        "Final guide",
    )
    .unwrap();
    let newer = h
        .controller
        .paths()
        .walkthroughs_dir
        .join("2099-01-02_03-04-05");
    fs::create_dir(&newer).unwrap();
    fs::write(newer.join(ow_walkthrough::DRAFT_NAME), "{}").unwrap();

    let c = std::sync::Arc::new(h.controller);
    let runtime = c.hotkey_runtime();
    runtime.start(c.clone());
    let key = |k: &str, pressed, timestamp_secs| {
        h.hotkeys
            .inject_event(RawInputEvent::Key {
                key: k.into(),
                pressed,
                timestamp_secs,
                injected: false,
                extra_info: 0,
            })
            .swallow
    };
    let chord = |at: f64| {
        key("ctrl", true, at);
        key("shift", true, at + 0.01);
        let matched = key("f12", true, at + 0.02);
        key("f12", false, at + 0.03);
        key("shift", false, at + 0.04);
        key("ctrl", false, at + 0.05);
        matched
    };
    assert_eq!(c.get_settings().paste_walkthrough_hotkey, "ctrl+shift+f12");
    key("ctrl", true, 0.);
    assert!(!key("v", true, 0.01));
    key("v", false, 0.02);
    key("ctrl", false, 0.03);
    async fn until(ready: impl Fn() -> bool) {
        for _ in 0..500 {
            if ready() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("Walkthrough paste did not complete");
    }
    h.keys.set_modifiers_stuck(true);
    assert!(chord(0.5));
    until(|| {
        h.emitter.events().iter().any(|(name, p)| {
            name == "toast"
                && p["message"]
                    .as_str()
                    .is_some_and(|s| s.contains("shortcut keys are still held"))
        })
    })
    .await;
    assert!(h.keys.actions().is_empty());
    h.keys.hold_modifiers_for_polls(2);
    assert!(chord(1.));
    until(|| !h.keys.actions().is_empty()).await;
    assert_eq!(h.keys.actions(), [Paste]);
    assert_eq!(h.clipboard.files(), [pdf]);
    assert!(chord(2.));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(h.keys.actions(), [Paste]);
    until(|| h.keys.actions().len() >= 2).await;
    assert_eq!(h.keys.actions(), [Paste, Paste]);
    assert!(h.clipboard.files().is_empty());
    let prompt = h.clipboard.read_text().unwrap().unwrap();
    assert!(prompt.contains("write-up.pdf"));
    assert!(prompt.contains("carry out the tasks and changes"));
    assert!(h.clipboard.read_marker().unwrap().is_none());

    c.update_settings(UiAppSettingsPatch {
        paste_walkthrough_hotkey: Some("f9".into()),
        ..Default::default()
    })
    .unwrap();
    assert!(!chord(3.));
    assert!(
        !c.detect_hotkey_conflicts("f9", Some("recordToggleHotkey"))
            .conflicts
            .is_empty()
    );
    // A broken newer export must never make us send a different document.
    fs::write(newer.join(ow_walkthrough::MANIFEST_NAME), "not json").unwrap();
    assert!(key("f9", true, 4.));
    key("f9", false, 4.1);
    until(|| {
        h.emitter.events().iter().any(|(name, p)| {
            name == "toast"
                && p["message"]
                    .as_str()
                    .is_some_and(|s| s.contains("Couldn't open the latest walkthrough"))
        })
    })
    .await;
    assert_eq!(h.keys.actions(), [Paste, Paste]);
    c.update_settings(UiAppSettingsPatch {
        paste_walkthrough_hotkey: Some(String::new()),
        ..Default::default()
    })
    .unwrap();
    assert!(!key("f9", true, 5.));
    assert!(!chord(6.));
    runtime.stop(&c);
}

#[test]
fn walkthrough_paste_shutdown_during_pdf_delay_cancels_pending_instructions() {
    let h = common::build_harness(vec![]);
    let folder = finished_paste_fixture(&h, true, true);
    let pdf = folder.join(ow_walkthrough::PDF_NAME);
    assert_eq!(h.keys.actions().len(), 1);
    h.controller.shutdown();
    std::thread::sleep(ow_platform::walkthrough_paste::PDF_READ_DELAY + Duration::from_millis(120));
    assert_eq!(h.keys.actions().len(), 1);
    assert_eq!(h.clipboard.files(), [pdf]);
}

#[tokio::test]
async fn original_shortcut_waits_for_release_and_only_switches_on_delivery() {
    use openwhisper_app_lib::controller::UiHistoryEntryPatch;
    use ow_db::{
        HistoryRepository, NewHistoryEntry,
        history::TranscriptVersion::{Ai, Original},
    };
    use ow_platform::{
        autopaste::RecordedKeyAction::Paste, clipboard::ClipboardPort, hotkeys::RawInputEvent,
    };

    let h = common::build_harness(vec![]);
    let c = std::sync::Arc::new(h.controller);
    c.update_settings(UiAppSettingsPatch {
        auto_paste: Some(false),
        restore_clipboard: Some(true),
        paste_original_hotkey: Some("ctrl+shift+f9".into()),
        ..Default::default()
    })
    .unwrap();
    let repo = HistoryRepository::new(c.database().clone());
    let saved = repo
        .insert(NewHistoryEntry {
            raw_text: "um say it again".into(),
            cleaned_text: Some("Say it again.".into()),
            ..Default::default()
        })
        .unwrap();
    let entry = || c.get_history_entry(&saved.id).unwrap().unwrap();
    let runtime = c.hotkey_runtime();
    runtime.start(c.clone());
    let press = |at: f64| {
        for (i, key) in ["ctrl", "shift", "f9", "f9", "shift", "ctrl"]
            .into_iter()
            .enumerate()
        {
            let result = h.hotkeys.inject_event(RawInputEvent::Key {
                key: key.into(),
                pressed: i < 3,
                timestamp_secs: at + 0.01 * i as f64,
                injected: false,
                extra_info: 0,
            });
            if i == 2 {
                assert!(result.swallow);
                assert_eq!(result.events.len(), 1);
                assert_eq!(result.events[0].action, "paste_last_original");
            }
        }
    };
    let notice = async |fragment: &str| {
        for _ in 0..300 {
            if h.emitter.events().iter().any(|(name, p)| {
                name == "toast" && p["message"].as_str().is_some_and(|m| m.contains(fragment))
            }) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("Missing original shortcut notice: {fragment}");
    };
    c.copy_last_original();
    assert_eq!(h.clipboard.read_text().unwrap().unwrap(), saved.raw_text);
    assert_eq!(entry().version, Some(Ai));
    h.clipboard.simulate_external_copy("before");
    h.keys.set_modifiers_stuck(true);
    press(1.);
    notice("Release the shortcut").await;
    assert!(h.keys.actions().is_empty());
    assert_eq!(h.clipboard.read_text().unwrap().unwrap(), "before");
    h.keys.set_modifiers_stuck(false);
    c.start_dictation().unwrap();
    press(2.);
    notice("Finish the current dictation").await;
    assert!(h.keys.actions().is_empty());
    c.cancel_dictation().unwrap();
    h.keys.fail_next("blocked");
    press(3.);
    notice("Original copied").await;
    assert_eq!(entry().version, Some(Ai));
    assert_eq!(h.clipboard.read_text().unwrap().unwrap(), saved.raw_text);
    h.keys.clear_actions();
    h.keys.hold_modifiers_for_polls(2);
    h.clipboard.simulate_external_copy("before");
    press(4.);
    notice("Pasted the original").await;
    assert_eq!(h.keys.actions(), [Paste]);
    let selected = entry();
    assert_eq!(selected.version, Some(Original));
    assert_eq!(selected.text, saved.raw_text);
    assert!(!selected.cleaned_up);
    assert_eq!(selected.ai_text, saved.cleaned_text);
    assert_eq!(selected.word_count, 4);
    for _ in 0..200 {
        if h.clipboard.read_text().unwrap().as_deref() == Some("before") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(h.clipboard.read_text().unwrap().unwrap(), "before");
    let back = c
        .update_history_entry(
            &saved.id,
            UiHistoryEntryPatch {
                version: Some(Ai),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(back.text, "Say it again.");
    assert_eq!(back.raw_text, saved.raw_text);
    assert_eq!(back.word_count, 3);
    repo.insert(NewHistoryEntry {
        raw_text: "unchanged".into(),
        created_at: Some(chrono::Utc::now() + chrono::Duration::seconds(1)),
        ..Default::default()
    })
    .unwrap();
    press(5.);
    notice("didn't change").await;
    assert_eq!(h.keys.actions(), [Paste]);
    assert_eq!(h.clipboard.read_text().unwrap().unwrap(), "before");
    runtime.stop(&c);
}

#[test]
fn meeting_knowledge_reads_multilingual_walkthrough_and_write_up_pdfs() {
    use ow_core::WalkthroughPageSize;
    use ow_walkthrough::{
        DocumentFormat, Look, Section, Walkthrough, render_markdown_pdf_bytes, render_pdf_bytes,
    };
    let folder = tempfile::tempdir().unwrap();
    let title = "設定";
    let lines = ["Check device", "Αθήνα", "مرحبا", "Шаг 75"];
    let body = lines.join("\n\n");
    let wt = Walkthrough {
        started_at: chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z").unwrap(),
        duration_s: 12.0,
        number: None,
        title: Some(title.into()),
        sections: vec![Section::new(body.clone(), None, None)],
    };
    let size = WalkthroughPageSize::Letter;
    let raw = render_pdf_bytes(&wt, size, &DocumentFormat::default())
        .unwrap()
        .0;
    let write_up = render_markdown_pdf_bytes(
        &format!("# {title}\n\n{body}"),
        folder.path(),
        title,
        size,
        &Look::default(),
    )
    .unwrap()
    .0;
    for bytes in [raw, write_up] {
        let text = ow_meeting::intel::knowledge::extract_pdf_text_bytes(&bytes).unwrap();
        for value in lines.into_iter().chain([title]) {
            assert_eq!(text.matches(value).count(), 1, "{text:?}");
        }
    }
}
