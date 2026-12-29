//! Desktop History actions with isolated profiles and no real devices.
#[allow(dead_code)]
mod common;

use common::build_harness;
use openwhisper_app_lib::controller::RecordingDestination;
use ow_db::{HistoryRepository, NewHistoryEntry};
use std::fs;

#[test]
fn calendar_pages_meeting_cards_without_repeating_the_first_page() {
    let h = build_harness(vec![]);
    let c = &h.controller;
    for id in ["one", "two", "three"] {
        c.meetings_repo()
            .create(ow_db::meetings::NewMeeting {
                id: Some(id.into()),
                title: id.into(),
                status: Some("completed".into()),
                ..Default::default()
            })
            .unwrap();
    }
    let rows = c.meeting_cards(true, 3).unwrap();
    let last = c.meeting_cards_page(true, 2, 2).unwrap();
    assert_eq!(last.len(), 1);
    assert_eq!(last[0].id, rows[2].id);
}

#[test]
fn clearing_history_crosses_page_boundaries_and_keeps_shared_audio_and_other_devices() {
    let h = build_harness(vec![]);
    let c = &h.controller;
    let repo = HistoryRepository::new(c.database().clone());
    let root = c.save_folders().recordings;
    fs::create_dir_all(&root).unwrap();
    let own = root.join("recording_20261002_134512.wav");
    let shared = root.join("recording_20261002_134512-2.wav");
    let unrelated = root.join("recording_user.wav");
    for path in [&own, &shared, &unrelated] {
        fs::write(path, b"audio").unwrap();
    }
    for i in 0..105 {
        repo.insert(NewHistoryEntry {
            raw_text: "Keep the audio".into(),
            audio_path: Some(own.display().to_string()),
            metadata_json: Some(format!(r#"{{"source_name":"Quick Record · Profile {i}"}}"#)),
            ..Default::default()
        })
        .unwrap();
    }
    let remote = repo
        .insert(NewHistoryEntry {
            raw_text: "From another computer".into(),
            audio_path: Some(shared.display().to_string()),
            metadata_json: Some(
                r#"{"origin_device_id":"other","origin_device_name":"Study"}"#.into(),
            ),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(c.query_history(Default::default()).unwrap().len(), 100);
    assert_eq!(
        c.query_history(openwhisper_app_lib::controller::UiHistoryQuery {
            search: Some("Profile 104".into()),
            ..Default::default()
        })
        .unwrap()
        .len(),
        1
    );
    assert_eq!(c.clear_local_history(false).unwrap().entries, 105);
    assert!(own.exists());
    let result = c.clear_local_history(true).unwrap();
    assert_eq!(
        (result.entries, result.recordings, result.failures),
        (0, 1, 0)
    );
    assert!(!own.exists());
    assert!(unrelated.exists() && shared.exists());
    assert_eq!(
        c.query_history(Default::default()).unwrap()[0].id,
        remote.id
    );
    assert!(
        h.emitter
            .events()
            .iter()
            .any(|(name, event)| name == "history:changed" && event["action"] == "cleared")
    );
}

#[test]
fn reviewed_retries_recheck_the_destination_and_queue_before_each_take() {
    let h = build_harness(vec![]);
    let c = &h.controller;
    let repo = HistoryRepository::new(c.database().clone());
    let path = c
        .save_folders()
        .recordings
        .join("recording_20261002_113030.wav");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    ow_meeting::capture::write_wav_pcm16(&path, &vec![0.2; 16000], 16_000).unwrap();
    let take = repo
        .insert(NewHistoryEntry {
            source: Some("failed_recording".into()),
            audio_path: Some(path.display().to_string()),
            ..Default::default()
        })
        .unwrap();
    let settings = c
        .update_settings(openwhisper_app_lib::controller::UiAppSettingsPatch {
            cleanup_enabled: Some(false),
            ..Default::default()
        })
        .unwrap();
    let destination = RecordingDestination {
        backend: settings.selected_backend,
        speech_destination: None,
        model: settings.selected_model_id,
        host: settings.remote_paired_host,
        cleanup_provider: None,
        cleanup_model: None,
    };
    let mut stale = destination.clone();
    stale.speech_destination = Some("External server".into());
    assert!(c.retry_recording_to(&take.id, stale, true).is_err());
    c.keep_failed_recording(&take.id).unwrap();
    assert!(
        c.retry_recording_to(&take.id, destination.clone(), true)
            .is_err()
    );
    assert_eq!(h.speech.transcribe_calls(), 0);
    h.speech.push_response(Ok(ow_engine::Transcript {
        text: "Retried with review".into(),
        ..Default::default()
    }));
    let saved = c.retry_recording_to(&take.id, destination, false).unwrap();
    assert_eq!(saved.id, take.id);
    assert_eq!(saved.text, "Retried with review");
    assert_eq!(h.speech.transcribe_calls(), 1);
}

#[test]
fn keeping_a_failed_take_skips_bulk_retry_but_preserves_manual_retry_and_audio() {
    let h = build_harness(vec![]);
    let c = &h.controller;
    let repo = HistoryRepository::new(c.database().clone());
    let path = c
        .save_folders()
        .recordings
        .join("recording_20261002_134512.wav");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    ow_meeting::capture::write_wav_pcm16(&path, &vec![0.2; 16000], 16_000).unwrap();
    let take = repo
        .insert(NewHistoryEntry {
            source: Some("failed_recording".into()),
            audio_path: Some(path.display().to_string()),
            metadata_json: Some(r#"{"failed":true,"source_name":"Quick Record"}"#.into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(c.recording_retry_queue().unwrap()[0].id, take.id);
    assert!(repo.queued_recording(&take.id).unwrap().is_some());
    assert!(c.keep_failed_recording(&take.id).unwrap());
    assert!(repo.queued_recording(&take.id).unwrap().is_none());
    assert!(c.recording_retry_queue().unwrap().is_empty());
    h.speech.push_response(Ok(ow_engine::Transcript {
        text: "Recovered".into(),
        ..Default::default()
    }));
    let entry = c.retry_recording(&take.id).unwrap();
    assert_eq!(entry.text, "Recovered");
    assert_eq!(entry.source_name.as_deref(), Some("Quick Record"));
    assert!(!c.keep_failed_recording(&take.id).unwrap());
    assert!(
        !c.delete_history_entry_guarded(&take.id, true, true)
            .unwrap()
    );
    assert!(path.exists());
    assert!(c.retry_recording(&take.id).is_err());
    let settings = c.get_settings();
    let mut destination = RecordingDestination {
        backend: settings.selected_backend,
        speech_destination: None,
        model: settings.selected_model_id,
        host: settings.remote_paired_host,
        cleanup_provider: None,
        cleanup_model: None,
    };
    let mut stale = destination.clone();
    stale.model = "changed".into();
    assert!(c.transcribe_saved_recording(&take.id, None, stale).is_err());
    if settings.cleanup_enabled {
        destination.cleanup_provider = Some(settings.cleanup_provider);
        destination.cleanup_model = Some(settings.cleanup_model);
    }
    h.speech.push_response(Ok(ow_engine::Transcript {
        text: "Second pass".into(),
        ..Default::default()
    }));
    let second = c
        .transcribe_saved_recording(&take.id, None, destination.clone())
        .unwrap();
    assert_ne!(entry.id, second.id);
    assert_eq!(second.text, "Second pass");
    assert_eq!(second.duration_ms, 1000);
    assert!(second.audio_path.is_none());
    assert_eq!(repo.get(&take.id).unwrap().unwrap().raw_text, "Recovered");
    let preview = tempfile::NamedTempFile::new().unwrap().into_temp_path();
    fs::copy(&path, &preview).unwrap();
    let file = preview.to_path_buf();
    h.speech.push_response(Ok(ow_engine::Transcript {
        text: "Paired transcript".into(),
        ..Default::default()
    }));
    let paired = c
        .transcribe_saved_recording("remote", Some(std::sync::Arc::new(preview)), destination)
        .unwrap();
    assert_eq!(paired.text, "Paired transcript");
    assert!(paired.audio_path.is_none());
    assert_eq!(paired.source_name.as_deref(), Some("Paired recording"));
    assert!(!file.exists());
    assert!(
        repo.complete_failed_recording(&take.id, Default::default())
            .is_err()
    );
    assert!(c.delete_history_entry_with_audio(&take.id, false).unwrap());
    assert!(path.exists());
}
