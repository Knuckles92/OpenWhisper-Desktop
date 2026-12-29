//! Live device blocks, saved-session recovery and retry with synthetic audio only.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ow_db::{Database, MeetingsRepository};
use ow_engine::backend::FakeSpeechBackend;
use ow_engine::{CancellationToken, Transcript};
use ow_meeting::asr::{MeetingAsrConfig, MeetingAsrWorker, stable_segment_id};
use ow_meeting::capture::{AudioChannel, AudioFrame, FakeMeetingAudioPort, SpoolManifest};
use ow_meeting::consent::DenyAllConsentGate;
use ow_meeting::engine::{MeetingEngine, MeetingEngineDeps, MeetingStartOptions};
use ow_meeting::recovery::{finalize_recovered_meeting, scan_interrupted_meetings};

fn worker(speech: Arc<FakeSpeechBackend>) -> MeetingAsrWorker {
    MeetingAsrWorker::new(
        speech,
        MeetingAsrConfig {
            preview_enabled: false,
            ..Default::default()
        },
    )
}

async fn start_live(
    root: &std::path::Path,
) -> (
    Arc<MeetingEngine>,
    Arc<FakeMeetingAudioPort>,
    Arc<MeetingsRepository>,
    ow_meeting::engine::MeetingStartOutcome,
) {
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let port = Arc::new(FakeMeetingAudioPort::new());
    let speech = Arc::new(FakeSpeechBackend::ready());
    speech.set_responder(|samples, _| {
        Ok(Transcript {
            text: if samples[0] > 0.0 { "Before" } else { "After" }.into(),
            ..Default::default()
        })
    });
    let engine = Arc::new(MeetingEngine::new(MeetingEngineDeps {
        repo: repo.clone(),
        audio_port: port.clone(),
        asr_worker: Arc::new(worker(speech)),
        diarizer: None,
        consent_gate: Arc::new(DenyAllConsentGate),
        core_factory: None,
        read_sources: None,
        fast_judge: None,
    }));
    let cancel = CancellationToken::none();
    let session = engine
        .start_capturing(
            MeetingStartOptions {
                spool_root: root.to_owned(),
                ..Default::default()
            },
            cancel,
        )
        .await
        .unwrap();
    (engine, port, repo, session)
}

#[tokio::test]
async fn a_full_capture_queue_reports_loss_before_end_and_keeps_partial_audio() {
    let dir = tempfile::tempdir().unwrap();
    let (engine, port, _, session) = start_live(dir.path()).await;
    let cancel = CancellationToken::none();
    let path = dir.path().join(&session.meeting_id);
    // On a single-thread runtime this fills all 256 slots before the
    // spool worker can consume the first callback.
    for i in 0..270 {
        assert!(port.push_frame(AudioFrame {
            channel: AudioChannel::Me,
            samples_16k: vec![0.25; 160],
            start_s: i as f64 / 100.,
            end_s: (i + 1) as f64 / 100.,
        }));
    }
    let status = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let status = engine.capture_status(&session.meeting_id).unwrap();
            if status.audio_incomplete {
                break status;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(status.dropped_frames, 14);
    assert_eq!(
        status.integrity_error,
        "Some audio was lost during capture."
    );
    let outcome = engine.end(&cancel).await.unwrap();
    assert_eq!(
        outcome.capture_warning.as_deref(),
        Some("Lost 14 audio frames during capture.")
    );
    assert_eq!(
        path.join("session_mic.pcm").metadata().unwrap().len(),
        256 * 160 * 2
    );
    assert!(engine.capture_status(&session.meeting_id).is_none());
}

#[tokio::test]
async fn microphone_outage_keeps_the_gap_in_wav_and_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let (engine, port, repo, session) = start_live(dir.path()).await;
    let cancel = CancellationToken::none();
    let path = dir.path().join(&session.meeting_id);
    for (start_s, level) in [(2.5, 0.25), (5.5, -0.25), (6.25, -0.25), (7.26, -0.25)] {
        assert!(port.push_frame(AudioFrame {
            channel: AudioChannel::Me,
            samples_16k: vec![level; 16_000],
            start_s,
            end_s: start_s + 1.,
        }));
    }
    assert_eq!(engine.end(&cancel).await.unwrap().capture_warning, None);
    let doc: SpoolManifest =
        serde_json::from_reader(File::open(path.join("manifest.json")).unwrap()).unwrap();
    let chunks = doc
        .chunks
        .iter()
        .map(|c| (c.start_s, c.end_s))
        .collect::<Vec<_>>();
    assert_eq!(chunks, vec![(2.5, 3.5), (5.5, 8.25)]);
    let rows = repo.list_segments(&session.meeting_id).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!((rows[0].start_ms, rows[1].start_ms), (2500, 5500));
    let (pcm, rate) = ow_meeting::capture::read_wav_pcm16(&path.join("session_mic.wav")).unwrap();
    assert_eq!(rate, 16_000);
    assert_eq!(pcm.len(), 92_000);
    assert!(pcm[..16_000].iter().all(|x| *x > 0.24));
    assert!(pcm[16_000..48_000].iter().all(|x| *x == 0.0));
    assert!(pcm[48_000..].iter().all(|x| *x < -0.24));
}

#[tokio::test]
async fn capture_keeps_both_tracks_while_speech_is_blocked_then_drains_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let port = Arc::new(FakeMeetingAudioPort::new());
    let speech = Arc::new(FakeSpeechBackend::ready());
    let (entered, first) = tokio::sync::oneshot::channel();
    let (resume, waiting) = std::sync::mpsc::channel();
    let gate = Mutex::new(Some((entered, waiting)));
    speech.set_responder(move |samples, _| {
        if let Some((entered, waiting)) = gate.lock().unwrap().take() {
            entered.send(()).unwrap();
            waiting.recv_timeout(Duration::from_secs(15)).unwrap();
        }
        Ok(Transcript {
            text: format!("Block {}", (samples[0] * 32.).round() as u32),
            ..Default::default()
        })
    });
    let engine = Arc::new(MeetingEngine::new(MeetingEngineDeps {
        repo: repo.clone(),
        audio_port: port.clone(),
        asr_worker: Arc::new(worker(speech.clone())),
        diarizer: None,
        consent_gate: Arc::new(DenyAllConsentGate),
        core_factory: None,
        read_sources: None,
        fast_judge: None,
    }));
    let cancel = CancellationToken::none();
    let session = engine
        .start_capturing(
            MeetingStartOptions {
                spool_root: dir.path().to_owned(),
                ..Default::default()
            },
            cancel.clone(),
        )
        .await
        .unwrap();
    let path = dir.path().join(&session.meeting_id);
    let push = |index: usize| {
        let start_s = (index / 2 * 3) as f64;
        assert!(port.push_frame(AudioFrame {
            channel: if index.is_multiple_of(2) {
                AudioChannel::Me
            } else {
                AudioChannel::Others
            },
            samples_16k: vec![(index + 1) as f32 / 32.; 48_000],
            start_s,
            end_s: start_s + 3.0,
        }));
    };
    push(0);
    tokio::time::timeout(Duration::from_secs(5), first)
        .await
        .unwrap()
        .unwrap();
    for i in 1..12 {
        push(i);
    }
    let manifest = || -> SpoolManifest {
        serde_json::from_reader(File::open(path.join("manifest.json")).unwrap()).unwrap()
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while manifest().chunks.len() < 12 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("waiting for ASR cannot stop the spool writer");
    assert!(manifest().chunks.iter().all(|c| !c.committed));
    for name in ["session_mic.pcm", "session_loopback.pcm"] {
        assert_eq!(path.join(name).metadata().unwrap().len(), 18 * 16_000 * 2);
    }
    resume.send(()).unwrap();
    let ended = engine.end(&cancel).await.unwrap();
    assert_eq!(ended.capture_warning, None);
    let doc = manifest();
    assert_eq!(doc.chunks.len(), 12);
    assert!(doc.chunks.iter().all(|c| c.committed));
    assert_eq!(speech.transcribe_calls(), 12);
    let rows = repo.list_segments(&session.meeting_id).unwrap();
    assert_eq!(rows.len(), 12);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row.text, format!("Block {}", i + 1));
        assert_eq!(
            row.id,
            stable_segment_id(&session.meeting_id, i as i64 + 1, 0)
        );
    }
}

#[test]
#[ignore = "writes about 880 MiB of temporary audio"]
fn recover_two_hours_of_dual_channel_pcm() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("m_long");
    std::fs::create_dir(&dir).unwrap();
    for (path, level) in [
        ("session_mic.pcm", 4000i16),
        ("session_loopback.pcm", -4000),
    ] {
        let mut file = BufWriter::new(File::create(dir.join(path)).unwrap());
        let block = level.to_le_bytes().repeat(16_000);
        for _ in 0..7200 {
            file.write_all(&block).unwrap();
        }
        file.flush().unwrap();
    }
    let speech = Arc::new(FakeSpeechBackend::ready());
    speech.set_responder(|audio, _| {
        assert_eq!(audio.len(), 25 * 16_000);
        Ok(Transcript {
            text: if audio[0] > 0.0 {
                "Our microphone"
            } else {
                "Other speakers"
            }
            .into(),
            ..Default::default()
        })
    });
    let pending = scan_interrupted_meetings(root.path()).unwrap();
    assert_eq!(pending.len(), 1);
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let result = finalize_recovered_meeting(
        &pending[0],
        repo.clone(),
        &worker(speech.clone()),
        &CancellationToken::none(),
    )
    .unwrap();
    assert_eq!(speech.transcribe_calls(), 576);
    assert_eq!(result.recovered_segments, 576);
    let rows = repo.list_segments("m_long").unwrap();
    for (window, pair) in rows.as_chunks::<2>().0.iter().enumerate() {
        assert_eq!(pair[0].text, "Other speakers");
        assert_eq!(pair[1].text, "Our microphone");
        assert!(
            pair.iter().all(|s| s.start_ms == window as i64 * 25_000
                && s.end_ms == (window as i64 + 1) * 25_000)
        );
    }
    assert!(scan_interrupted_meetings(root.path()).unwrap().is_empty());
}

#[test]
fn persistence_failure_keeps_the_previous_transcript_in_memory_and_on_disk() {
    use ow_meeting::state::{MeetingState, MeetingStateStore};
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let store = MeetingStateStore::new(
        MeetingState::new("m_failed", "Read only"),
        Some(repo.clone()),
    );
    store.ensure_persisted(None, None).unwrap();
    let asr = worker(Arc::new(FakeSpeechBackend::ready()));
    let input = AudioFrame {
        channel: AudioChannel::Me,
        start_s: 0.,
        end_s: 1.,
        samples_16k: vec![0.3; 16_000],
    };
    let saved = store
        .append_segments(
            asr.transcribe_chunk(&input, &CancellationToken::none())
                .unwrap(),
        )
        .unwrap();
    assert_eq!(saved.len(), 1);
    assert!(store.append_segments(saved.clone()).is_err());
    assert_eq!(store.segments(), saved);
    let mut duplicate = saved[0].clone();
    duplicate.text = "Changed before error".into();
    assert!(
        store
            .replace_segments(vec![duplicate.clone(), duplicate])
            .is_err()
    );
    assert_eq!(store.segments(), saved);
    let rows = repo.list_segments("m_failed").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].text, saved[0].text);
}

#[test]
fn rereading_a_python_recording_preserves_the_live_transcript_on_failure_or_silence() {
    use ow_engine::EngineError;
    use ow_meeting::capture::write_wav_pcm16;
    use ow_meeting::refinalize::RefinalizeCoordinator;
    use ow_meeting::state::{MeetingState, MeetingStateStore};
    let dir = tempfile::tempdir().unwrap();
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let id = "m_saved";
    let store = MeetingStateStore::new(MeetingState::new(id, "Weekly review"), Some(repo.clone()));
    store
        .ensure_persisted(Some(dir.path().to_str().unwrap()), None)
        .unwrap();
    let backend = Arc::new(FakeSpeechBackend::ready());
    let worker = worker(backend.clone());
    let cancel = CancellationToken::none();
    let input = AudioFrame {
        channel: AudioChannel::Me,
        start_s: 0.,
        end_s: 1.,
        samples_16k: vec![0.3; 16_000],
    };
    let saved = store
        .append_segments(worker.transcribe_chunk(&input, &cancel).unwrap())
        .unwrap();
    let file = dir.path().join("mic_session.wav");
    write_wav_pcm16(&file, &vec![0.2; 55 * 16_000], 16_000).unwrap();
    let coordinator = RefinalizeCoordinator::new();
    let run = || coordinator.rerun_redecode(repo.clone(), id, dir.path(), &worker, &cancel);
    backend.push_response(Ok(Transcript {
        text: "Changed".into(),
        ..Default::default()
    }));
    backend.push_response(Err(EngineError::Inference("Overloaded".into())));
    assert!(run().unwrap_err().to_string().contains("window 2/3"));
    assert_eq!(repo.list_segments(id).unwrap()[0].id, saved[0].id);
    write_wav_pcm16(&file, &[0.; 1000], 16_000).unwrap();
    assert_eq!(run().unwrap().applied, 0);
    assert_eq!(repo.list_segments(id).unwrap()[0].text, saved[0].text);
    std::fs::write(dir.path().join("mic_session.json"), r#"{"origin_s":1.75}"#).unwrap();
    write_wav_pcm16(&file, &[0.2; 16000], 16_000).unwrap();
    assert_eq!(run().unwrap().applied, 1);
    assert_eq!(repo.list_segments(id).unwrap()[0].start_ms, 1750);
}

#[test]
fn missing_system_track_uses_saved_chunks_and_preserves_the_gap() {
    let root = tempfile::tempdir().unwrap();
    let spool =
        ow_meeting::capture::MeetingSpool::open(root.path(), "m_tracks", "Both tracks", false)
            .unwrap();
    for (channel, start_s, level) in [
        (AudioChannel::Me, 1.0, 0.1),
        (AudioChannel::Others, 2.5, 0.25),
        (AudioChannel::Others, 5.5, -0.25),
    ] {
        spool
            .write_chunk(&AudioFrame {
                channel,
                start_s,
                end_s: start_s + 1.,
                samples_16k: vec![level; 16_000],
            })
            .unwrap();
    }
    drop(spool);
    let item = scan_interrupted_meetings(root.path()).unwrap().remove(0);
    std::fs::remove_file(item.spool_dir.join("session_loopback.pcm")).unwrap();
    let speech = Arc::new(FakeSpeechBackend::ready());
    speech.set_responder(|audio, _| {
        let text = if audio.len() == 16_000 {
            "Local microphone"
        } else {
            assert_eq!(audio.len(), 64_000);
            assert!(audio[0] > 0.2 && audio[48_000] < -0.2);
            assert!(audio[16_000..48_000].iter().all(|s| *s == 0.));
            "Remote participants"
        };
        Ok(Transcript {
            text: text.into(),
            ..Default::default()
        })
    });
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let result = finalize_recovered_meeting(
        &item,
        repo.clone(),
        &worker(speech),
        &CancellationToken::none(),
    )
    .unwrap();
    assert!(result.salvaged_loopback_wav.unwrap().is_file());
    let rows = repo.list_segments(&item.meeting_id).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].start_ms, 1000);
    assert_eq!(rows[1].start_ms, 2500);
    assert_eq!(rows[1].end_ms, 6500);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_meeting_keeps_its_session_when_the_previous_report_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let engine = Arc::new(MeetingEngine::new(MeetingEngineDeps {
        repo: repo.clone(),
        audio_port: Arc::new(FakeMeetingAudioPort::new()),
        asr_worker: Arc::new(worker(Arc::new(FakeSpeechBackend::ready()))),
        diarizer: None,
        consent_gate: Arc::new(DenyAllConsentGate),
        core_factory: None,
        read_sources: None,
        fast_judge: None,
    }));
    let start = || {
        engine.start_capturing(
            MeetingStartOptions {
                spool_root: dir.path().to_owned(),
                ..Default::default()
            },
            CancellationToken::none(),
        )
    };
    let first = start().await.unwrap().meeting_id;
    let (available, ready) = tokio::sync::oneshot::channel();
    let (resume, waiting) = std::sync::mpsc::channel();
    let ending = engine.clone();
    let previous = tokio::spawn(async move {
        ending
            .end_with_handoff(&CancellationToken::none(), None, move || {
                available.send(()).unwrap();
                waiting.recv_timeout(Duration::from_secs(10)).unwrap();
            })
            .await
            .unwrap()
    });
    tokio::time::timeout(Duration::from_secs(10), ready)
        .await
        .unwrap()
        .unwrap();
    let frozen = repo.get(&first).unwrap().unwrap();
    assert!(frozen.ended_at.is_some());
    assert_eq!(frozen.status, "finalizing");
    let second = start().await.unwrap().meeting_id;
    resume.send(()).unwrap();
    assert_eq!(previous.await.unwrap().meeting_id, first);
    assert_eq!(repo.get(&first).unwrap().unwrap().ended_at, frozen.ended_at);
    assert!(engine.is_active());
    assert_eq!(engine.active_meeting_id(), Some(second.clone()));
    assert_eq!(
        engine
            .end(&CancellationToken::none())
            .await
            .unwrap()
            .meeting_id,
        second
    );
}

#[test]
fn transcript_edit_and_undo_survive_reopening_without_losing_new_speech() {
    use ow_meeting::state::{ActorType, MeetingState, MeetingStateStore, StoredSegment};
    use serde_json::json;

    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let id = "m_edits";
    let store = MeetingStateStore::new(MeetingState::new(id, "Edits"), Some(repo.clone()));
    store.ensure_persisted(None, None).unwrap();
    let line = |n: i64| StoredSegment {
        id: format!("s{n}"),
        seq: n,
        start_s: n as f64,
        end_s: (n + 1) as f64,
        text: format!("Original {n}"),
        channel: "loopback".into(),
        speaker_participant_id: None,
        speaker_label: Some("Others".into()),
        speaker_pinned: false,
        speaker_source: "channel".into(),
    };
    store.append_segments(vec![line(1)]).unwrap();
    let reopen = || MeetingStateStore::open_from_db(repo.clone(), id).unwrap();
    let ops = [
        json!({"op":"revise_segment_text", "segment_id":"s1", "text":"Corrected"}),
        json!({"op":"upsert_participant", "id":"p_sue", "display_name":"Sue", "kind":"others_cluster"}),
        json!({"op":"reassign_segment_speaker", "segment_id":"s1", "participant_id":"p_sue"}),
    ];
    let results = store.apply(ActorType::Host, None, &ops);
    assert!(results.iter().all(|r| r.ok), "{results:?}");
    let seq = store.snapshot().seq;
    let edited = reopen().get_segment("s1").unwrap();
    assert_eq!(edited.text, "Corrected");
    assert_eq!(edited.speaker_participant_id.as_deref(), Some("p_sue"));
    assert_eq!(edited.speaker_label.as_deref(), Some("Sue"));
    assert!(edited.speaker_pinned);
    store.append_segments(vec![line(2)]).unwrap();
    store.update_runtime(|s| s.status = "paused".into());
    assert!(store.undo(seq, None).ok);
    for view in [&store, &reopen()] {
        assert_eq!(view.snapshot().status, "paused");
        assert_eq!(view.segments(), vec![line(1), line(2)]);
    }

    // A pin made outside this view must prevent a late automatic speaker
    // assignment from overwriting it or leaving a half-committed text edit.
    repo.assign_segment_speaker("s1", None, Some("Pinned"), true)
        .unwrap();
    let mut events = store.subscribe();
    let before = store.snapshot();
    let audit_count = store.audit_events(None, 100).len();
    let results = store.apply(ActorType::System, None, &ops);
    assert!(
        results
            .iter()
            .all(|r| !r.ok && r.reason.as_deref() == Some("persistence_failed")),
        "{results:?}"
    );
    assert_eq!(store.snapshot(), before);
    assert_eq!(store.get_segment("s1").unwrap(), line(1));
    assert_eq!(store.audit_events(None, 100).len(), audit_count);
    assert!(events.try_recv().is_err());
    let pinned = reopen().get_segment("s1").unwrap();
    assert_eq!(pinned.text, "Original 1");
    assert_eq!(pinned.speaker_label.as_deref(), Some("Pinned"));
    assert!(pinned.speaker_pinned);
    assert!(store.apply(ActorType::Host, None, &ops[..1])[0].ok);
    let corrected = reopen().get_segment("s1").unwrap();
    assert_eq!(corrected.text, "Corrected");
    assert_eq!(corrected.speaker_label.as_deref(), Some("Pinned"));
    assert!(corrected.speaker_pinned);
}
