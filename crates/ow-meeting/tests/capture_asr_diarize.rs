use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ow_core::{AppSettings, MeetingSpeakerIdBackend};
use ow_db::{Database, MeetingsRepository};
use ow_engine::backend::{FakeSpeechBackend, ModelLoadConfig, SpeechBackend};
use ow_engine::{CancellationToken, TARGET_SAMPLE_RATE, Transcript, TranscriptSegment};
use ow_meeting::asr::{MeetingAsrConfig, MeetingAsrWorker, is_hallucination, remove_mic_echo};
use ow_meeting::capture::{
    AudioChannel, AudioFrame, MeetingSpool, mix_loopback_to_mono,
    should_try_stereo_loopback_fallback, write_wav_pcm16,
};
use ow_meeting::consent::{ConsentDecision, ScriptedConsentGate, resolve_meeting_speaker_backend};
use ow_meeting::diarize::{
    CloudSpeakerTurn, FakeSpeakerEmbedder, OPENAI_SPEAKER_FAILURE_MSG, OnlineDiarizer,
    OnnxWeSpeakerEmbedder, OpenAiSpeakerUploader, compute_fbank_80,
    confirm_desktop_openai_speaker_pass, run_explicit_openai_speaker_pass,
};
use ow_meeting::recovery::{finalize_recovered_meeting, scan_interrupted_meetings};
use ow_meeting::state::{MeetingState, MeetingStateStore, StoredSegment};
use tempfile::tempdir;

fn sine_wave(freq_hz: f32, duration_s: f32, amp: f32) -> Vec<f32> {
    let n = (duration_s * TARGET_SAMPLE_RATE as f32) as usize;
    (0..n)
        .map(|i| {
            let t = i as f32 / TARGET_SAMPLE_RATE as f32;
            amp * (2.0 * std::f32::consts::PI * freq_hz * t).sin()
        })
        .collect()
}

#[test]
fn surround_loopback_downmix_and_stereo_fallback_policy() {
    // 5.1 surround: FL=0.6, FR=0.6, C=0, LFE=1.0 (dropped), SL=0, SR=0 -> stereo keeps 0.6!
    let mut interleaved = Vec::new();
    for _ in 0..10 {
        interleaved.extend_from_slice(&[0.6, 0.6, 0.0, 1.0, 0.0, 0.0]);
    }
    let mono = mix_loopback_to_mono(&interleaved, 6);
    assert_eq!(mono.len(), 10);
    assert!((mono[0] - 0.6).abs() < 1e-5);

    // Center-only speech on 5.1 mixes in at -3 dB (~0.7071)
    let center_only = [0.0, 0.0, 1.0, 0.0, 0.0, 0.0];
    let mono_c = mix_loopback_to_mono(&center_only, 6);
    assert!((mono_c[0] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5);

    assert!(should_try_stereo_loopback_fallback(6));
    assert!(!should_try_stereo_loopback_fallback(2));
    assert!(!should_try_stereo_loopback_fallback(1));
}

#[test]
fn asr_worker_filters_hallucinations_silence_echo_and_enforces_coverage_guard() {
    assert!(is_hallucination(""));
    assert!(is_hallucination("   ...  "));
    assert!(is_hallucination("Thank you for watching"));
    assert!(is_hallucination("the the the the"));
    assert!(!is_hallucination(
        "We agreed to migrate the database next sprint."
    ));

    // Echo removal drops mic duplicate overlapping loopback
    let cleaned = remove_mic_echo(vec![
        StoredSegment {
            id: "sg_lb".to_owned(),
            seq: 1,
            start_s: 2.0,
            end_s: 4.0,
            text: "Hello team let us begin".to_owned(),
            channel: "loopback".to_owned(),
            speaker_participant_id: None,
            speaker_label: Some("Others".to_owned()),
            speaker_pinned: false,
            speaker_source: "channel".to_owned(),
        },
        StoredSegment {
            id: "sg_mic".to_owned(),
            seq: 2,
            start_s: 2.2,
            end_s: 4.1,
            text: "Hello team let us begin".to_owned(),
            channel: "mic".to_owned(),
            speaker_participant_id: None,
            speaker_label: Some("Me".to_owned()),
            speaker_pinned: false,
            speaker_source: "channel".to_owned(),
        },
    ]);
    assert_eq!(cleaned.len(), 1);
    assert_eq!(cleaned[0].id, "sg_lb");

    // Coverage guard preserves richer live transcript when offline re-decode returns too few words
    let tmp = tempdir().expect("tmp");
    let wav = tmp.path().join("session_mic.wav");
    write_wav_pcm16(&wav, &sine_wave(440.0, 1.0, 0.2), TARGET_SAMPLE_RATE).expect("wav");

    let backend = Arc::new(FakeSpeechBackend::new());
    backend
        .load_model(ModelLoadConfig::default())
        .expect("load");
    backend.push_response(Ok(Transcript {
        text: "Short".to_owned(),
        words: Vec::new(),
        segments: vec![TranscriptSegment {
            text: "Short".to_owned(),
            start_s: 0.0,
            end_s: 1.0,
        }],
        audio_processed_s: 1.0,
    }));

    let worker = MeetingAsrWorker::new(
        backend,
        MeetingAsrConfig {
            coverage_guard_enabled: true,
            coverage_guard_min_ratio: 0.6,
            ..Default::default()
        },
    );
    let existing = vec![StoredSegment {
        id: "sg_live".to_owned(),
        seq: 1,
        start_s: 0.0,
        end_s: 5.0,
        text: "This is a much longer live meeting transcript with plenty of real spoken words"
            .to_owned(),
        channel: "mic".to_owned(),
        speaker_participant_id: None,
        speaker_label: Some("Me".to_owned()),
        speaker_pinned: false,
        speaker_source: "channel".to_owned(),
    }];
    let outcome = worker
        .offline_redecode(Some(&wav), None, &existing, &CancellationToken::none())
        .expect("redecode");
    assert!(outcome.guarded_discarded);
    assert_eq!(outcome.segments.len(), 1);
    assert_eq!(outcome.segments[0].id, "sg_live");
}

#[test]
fn fbank_online_diarizer_clustering_pins_and_onnx_loader_error() {
    let audio = sine_wave(300.0, 1.0, 0.2);
    let fbank = compute_fbank_80(&audio);
    assert!(fbank.len() > 80);
    assert_eq!(fbank[0].len(), 80);

    // Dynamic ONNX loader fails cleanly when runtime DLL or model is absent (never statically linked)
    let err = OnnxWeSpeakerEmbedder::load(
        Path::new("nonexistent_onnxruntime.dll"),
        Path::new("nonexistent_wespeaker.onnx"),
    );
    assert!(err.is_err());

    let embedder = Arc::new(FakeSpeakerEmbedder::new());
    // Two orthogonal speaker vectors
    embedder.push_embedding(vec![1.0, 0.0, 0.0, 0.0]);
    embedder.push_embedding(vec![0.0, 1.0, 0.0, 0.0]);
    embedder.push_embedding(vec![0.98, 0.05, 0.0, 0.0]);

    let diarizer =
        OnlineDiarizer::new(Arc::clone(&embedder) as Arc<dyn ow_meeting::diarize::SpeakerEmbedder>);
    assert!(diarizer.is_available());

    let a1 = diarizer
        .assign("sg_1", 0.0, 1.0, &audio, TARGET_SAMPLE_RATE)
        .expect("assign 1");
    let a2 = diarizer
        .assign("sg_2", 2.0, 3.0, &audio, TARGET_SAMPLE_RATE)
        .expect("assign 2");
    let a3 = diarizer
        .assign("sg_3", 4.0, 5.0, &audio, TARGET_SAMPLE_RATE)
        .expect("assign 3");

    assert_eq!(a1.display_name, "Speaker 1");
    assert_eq!(a2.display_name, "Speaker 2");
    assert_eq!(a3.participant_id, a1.participant_id);

    // Too-short segment inherits nearest speaker within 10s
    let short_audio = vec![0.1f32; 100];
    let a_short = diarizer
        .assign("sg_short", 5.5, 5.7, &short_audio, TARGET_SAMPLE_RATE)
        .expect("inherit");
    assert_eq!(a_short.participant_id, a3.participant_id);

    // Human pin locks segment assignment
    diarizer.pin("sg_2", "p_alice");
    assert_eq!(diarizer.current_label("sg_2").as_deref(), Some("p_alice"));

    // Embedder failure degrades diarizer cleanly (single-latch)
    embedder.fail_next_call();
    assert!(
        diarizer
            .assign("sg_fail", 8.0, 9.0, &audio, TARGET_SAMPLE_RATE)
            .is_none()
    );
    assert!(!diarizer.is_available());
}

#[test]
fn recovery_rechecks_the_drive_after_scanning_before_finalizing_or_discarding() {
    use ow_db::storage::MeetingFolders;
    use ow_meeting::recovery::{
        delete_local_meeting, recover_with_optional_speech, scan_profile_meetings,
    };
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("recordings");
    let default = tmp.path().join("profile").join("meetings");
    let detached = tmp.path().join("detached");
    let db = Database::in_memory().unwrap();
    let repo = Arc::new(MeetingsRepository::new(db.clone()));
    let id = "stale";
    let dir = root.join(id);
    drop(MeetingSpool::open(&root, id, "Draft", false).unwrap());
    let row = repo
        .create(ow_db::NewMeeting {
            id: Some(id.into()),
            title: "Draft".into(),
            status: Some("needs_recovery".into()),
            spool_dir: Some(dir.display().to_string()),
            ..Default::default()
        })
        .unwrap();
    let folders = MeetingFolders::load(&db, &root, &default).unwrap();
    let target = scan_profile_meetings(&folders, &repo, None)
        .unwrap()
        .remove(0);
    assert!(!target.unavailable);
    std::fs::rename(&root, &detached).unwrap();
    let cancel = CancellationToken::none();
    assert!(recover_with_optional_speech(&target, Arc::clone(&repo), None, &cancel).is_err());
    assert!(delete_local_meeting(&folders, &repo, id, Some(&dir)).is_err());
    assert_eq!(repo.get(id).unwrap().unwrap().status, row.status);
    assert!(!root.exists());
    assert!(
        scan_profile_meetings(&folders, &repo, Some(id))
            .unwrap()
            .is_empty()
    );
    let placeholder = scan_profile_meetings(&folders, &repo, None)
        .unwrap()
        .remove(0);
    assert!(placeholder.unavailable);
    std::fs::rename(&detached, &root).unwrap();
    // Even after reconnection we must rescan, since the stale placeholder
    // could never establish the recording format or the audio it owns.
    assert!(recover_with_optional_speech(&placeholder, Arc::clone(&repo), None, &cancel).is_err());
    let moved_out = tmp.path().join("removed");
    std::fs::rename(&dir, &moved_out).unwrap();
    assert!(
        scan_profile_meetings(&folders, &repo, None)
            .unwrap()
            .is_empty()
    );
    assert!(moved_out.join("manifest.json").is_file());
}

#[test]
fn recovery_survives_a_failed_commit_and_keeps_the_original_stop_time() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("meetings");
    assert!(scan_interrupted_meetings(&root).unwrap().is_empty());
    std::fs::write(&root, "unavailable").unwrap();
    assert!(scan_interrupted_meetings(&root).is_err());
    std::fs::remove_file(&root).unwrap();
    drop(MeetingSpool::open(&root, "recover", "Interrupted", false).unwrap());
    let item = scan_interrupted_meetings(&root).unwrap().remove(0);
    let db = Database::in_memory().unwrap();
    let repo = Arc::new(MeetingsRepository::new(db.clone()));
    let row = repo
        .create(ow_db::NewMeeting {
            id: Some(item.meeting_id.clone()),
            title: item.title.clone(),
            status: Some("needs_recovery".into()),
            state_json: Some(
                r#"{"meeting_id":"recover","extra_field":17,"capture":{"audio_incomplete":true}}"#
                    .into(),
            ),
            ..Default::default()
        })
        .unwrap();
    let stopped = repo.get(&row.id).unwrap().unwrap().started_at + chrono::Duration::seconds(73);
    repo.update(
        &row.id,
        ow_db::MeetingUpdate {
            ended_at: Some(Some(stopped)),
            ..Default::default()
        },
    )
    .unwrap();
    let asr = MeetingAsrWorker::new(
        Arc::new(FakeSpeechBackend::new()),
        MeetingAsrConfig::default(),
    );
    let recover =
        || finalize_recovered_meeting(&item, Arc::clone(&repo), &asr, &CancellationToken::none());
    db.with_conn(|conn| {
        conn.execute_batch(
            "CREATE TEMP TRIGGER fail_save BEFORE UPDATE ON meetings WHEN new.status IN ('ended','failed')
          BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )?;
        Ok(())
    })
    .unwrap();
    assert!(recover().is_err());
    assert_eq!(scan_interrupted_meetings(&root).unwrap().len(), 1);
    db.with_conn(|conn| {
        conn.execute_batch("DROP TRIGGER fail_save;")?;
        Ok(())
    })
    .unwrap();
    recover().unwrap();
    let saved = repo.get(&row.id).unwrap().unwrap();
    assert_eq!(saved.ended_at, Some(stopped));
    assert_eq!(saved.status, "failed");
    let doc: serde_json::Value =
        serde_json::from_str(saved.state_json.as_deref().unwrap()).unwrap();
    assert_eq!(doc["extra_field"], 17);
    assert!(scan_interrupted_meetings(&root).unwrap().is_empty());
}

#[test]
fn recovery_rebuilds_a_short_pcm_from_registered_chunks_without_losing_the_gap() {
    use ow_meeting::capture::read_wav_pcm16;
    use ow_meeting::recovery::recover_with_optional_speech;

    let root = tempdir().unwrap();
    let spool = MeetingSpool::open(root.path(), "m_short", "Interrupted", false).unwrap();
    let dir = spool.dir().to_owned();
    // Absorb 50 ms of callback jitter, but preserve the actual 2 s outage.
    for (start_s, level, count) in [
        (2.5, 0.25, 8_000),
        (3.05, 0.25, 8_000),
        (5.5, -0.25, 16_000),
    ] {
        spool
            .write_chunk(&AudioFrame {
                channel: AudioChannel::Me,
                samples_16k: vec![level; count],
                start_s,
                end_s: start_s + count as f64 / f64::from(TARGET_SAMPLE_RATE),
            })
            .unwrap();
    }
    let other = spool
        .write_chunk(&AudioFrame {
            channel: AudioChannel::Others,
            samples_16k: vec![0.5; 16_000],
            start_s: 2.5,
            end_s: 3.5,
        })
        .unwrap();
    let pcm = dir.join("session_mic.pcm");
    // The backup chunks reached disk, but the last half second of the
    // continuous recording did not. Normal finalization already rejects it.
    std::fs::File::options()
        .write(true)
        .open(&pcm)
        .unwrap()
        .set_len(56_000 * 2)
        .unwrap();
    assert!(spool.finalize().is_err());
    drop(spool);

    // The loopback PCM is intact, so its redundant chunk isn't needed.
    std::fs::remove_file(dir.join(other.path)).unwrap();
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let recover = || {
        let item = scan_interrupted_meetings(root.path()).unwrap().remove(0);
        recover_with_optional_speech(&item, repo.clone(), None, &CancellationToken::none())
    };
    let last = dir.join("chunks/mic_000003.wav");
    let offline = root.path().join("offline.wav");
    std::fs::rename(&last, &offline).unwrap();
    assert!(
        recover().is_err(),
        "must not retire a recording with missing audio"
    );
    assert!(!dir.join("session_mic.wav").exists());
    // Even a well-formed replacement WAV cannot prove coverage if the
    // manifest says the chunk had more samples.
    write_wav_pcm16(&last, &[0.25; 128], TARGET_SAMPLE_RATE).unwrap();
    assert!(recover().is_err());
    assert!(!dir.join("session_mic.wav").exists());
    std::fs::remove_file(&last).unwrap();
    std::fs::rename(&offline, &last).unwrap();

    let recovered = recover().unwrap();
    let (other, _) = read_wav_pcm16(&recovered.salvaged_loopback_wav.unwrap()).unwrap();
    assert_eq!(other.len(), 16_000);
    assert!(other.iter().all(|s| *s > 0.49));
    let (audio, rate) = read_wav_pcm16(&recovered.salvaged_mic_wav.unwrap()).unwrap();
    assert_eq!((audio.len(), rate), (64_000, 16_000));
    assert!(audio[..16_000].iter().all(|s| *s > 0.24));
    assert!(audio[16_000..48_000].iter().all(|s| *s == 0.0));
    assert!(audio[48_000..].iter().all(|s| *s < -0.24));
    assert_eq!(pcm.metadata().unwrap().len(), 56_000 * 2);
    assert!(scan_interrupted_meetings(root.path()).unwrap().is_empty());
}

#[test]
fn recovery_does_not_replace_a_complete_wav_with_a_shorter_pcm() {
    use ow_meeting::recovery::salvage_pcm_tails;

    let root = tempdir().unwrap();
    let dir = root.path();
    let wav = dir.join("session_loopback.wav");
    write_wav_pcm16(&wav, &[0.5; 320], TARGET_SAMPLE_RATE).unwrap();
    let before = std::fs::read(&wav).unwrap();
    std::fs::write(dir.join("session_loopback.pcm"), [0; 128]).unwrap();
    let (_, saved) = salvage_pcm_tails(dir, TARGET_SAMPLE_RATE).unwrap();
    assert_eq!(saved.as_deref(), Some(wav.as_path()));
    assert_eq!(std::fs::read(wav).unwrap(), before);
}

#[test]
fn recovery_keeps_an_unreadable_wav_pending_when_no_other_audio_survived() {
    let root = tempdir().unwrap();
    let spool = MeetingSpool::open(root.path(), "m_bad", "Interrupted", false).unwrap();
    let wav = spool.session_wav_path(AudioChannel::Me);
    drop(spool);
    std::fs::write(&wav, b"broken").unwrap();
    let item = scan_interrupted_meetings(root.path()).unwrap().remove(0);
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let result = ow_meeting::recovery::recover_with_optional_speech(
        &item,
        repo,
        None,
        &CancellationToken::none(),
    );
    assert!(result.is_err());
    assert_eq!(scan_interrupted_meetings(root.path()).unwrap().len(), 1);
    assert_eq!(std::fs::read(wav).unwrap(), b"broken");
}

#[test]
fn crash_recovery_salvages_pcm_tails_and_keeps_remote_audio_local() {
    let tmp = tempdir().expect("tmp");
    let spool =
        MeetingSpool::open(tmp.path(), "m_crash", "Interrupted Standup", true).expect("open spool");
    let frame = AudioFrame {
        channel: AudioChannel::Me,
        samples_16k: sine_wave(440.0, 1.0, 0.25),
        start_s: 0.0,
        end_s: 1.0,
    };
    spool.write_chunk(&frame).expect("write chunk");
    // Drop spool WITHOUT calling finalize() to simulate a process crash!
    drop(spool);

    let interrupted = scan_interrupted_meetings(tmp.path()).expect("scan");
    assert_eq!(interrupted.len(), 1);
    assert_eq!(interrupted[0].meeting_id, "m_crash");
    assert!(interrupted[0].remote_asr_used);
    assert!(interrupted[0].has_mic_audio);

    let db = Database::in_memory().expect("db");
    let repo = Arc::new(MeetingsRepository::new(db));
    let backend = Arc::new(FakeSpeechBackend::new());
    backend
        .load_model(ModelLoadConfig::default())
        .expect("load");
    backend.push_response(Ok(Transcript {
        text: "Recovered audio from crash tail.".to_owned(),
        words: Vec::new(),
        segments: vec![TranscriptSegment {
            text: "Recovered audio from crash tail.".to_owned(),
            start_s: 0.0,
            end_s: 1.0,
        }],
        audio_processed_s: 1.0,
    }));
    let asr = MeetingAsrWorker::new(backend, MeetingAsrConfig::default());

    let outcome = finalize_recovered_meeting(
        &interrupted[0],
        Arc::clone(&repo),
        &asr,
        &CancellationToken::none(),
    )
    .expect("recover");
    assert!(outcome.kept_local_only);
    assert!(outcome.salvaged_mic_wav.is_some());
    assert_eq!(outcome.recovered_segments, 1);

    // Re-scanning finds no interrupted meetings left
    assert!(
        scan_interrupted_meetings(tmp.path())
            .expect("rescan")
            .is_empty()
    );
}

struct MockSpeakerUploader {
    uploaded: Mutex<Vec<PathBuf>>,
    fail_with: Mutex<Option<String>>,
}

#[async_trait]
impl OpenAiSpeakerUploader for MockSpeakerUploader {
    async fn identify_speakers(
        &self,
        system_audio_path: &Path,
    ) -> Result<Vec<CloudSpeakerTurn>, String> {
        self.uploaded
            .lock()
            .unwrap()
            .push(system_audio_path.to_path_buf());
        if let Some(err) = self.fail_with.lock().unwrap().take() {
            return Err(err);
        }
        Ok(vec![CloudSpeakerTurn {
            speaker: "Speaker A".to_owned(),
            start_s: 0.0,
            end_s: 5.0,
        }])
    }
}

#[tokio::test]
async fn openai_speaker_pass_is_desktop_only_and_sends_only_system_audio() {
    // Saved openai backend ALWAYS reads as Local (`a10-openai-speakers-read-local`)
    let mut settings = AppSettings::default();
    settings.meetings.meeting_speaker_id_backend = MeetingSpeakerIdBackend::OpenAi;
    assert_eq!(
        resolve_meeting_speaker_backend(&settings),
        MeetingSpeakerIdBackend::Local
    );

    let tmp = tempdir().expect("tmp");
    let lb_wav = tmp.path().join("loopback_session.wav");
    std::fs::write(
        tmp.path().join("loopback_session.json"),
        r#"{"origin_s":12.0}"#,
    )
    .unwrap();
    let mic_wav = tmp.path().join("session_mic.wav");
    write_wav_pcm16(&lb_wav, &sine_wave(300.0, 1.0, 0.2), TARGET_SAMPLE_RATE).expect("lb");
    write_wav_pcm16(&mic_wav, &sine_wave(400.0, 1.0, 0.2), TARGET_SAMPLE_RATE).expect("mic");

    let store = MeetingStateStore::new(MeetingState::new("m_spk", "Customer Call"), None);
    store
        .append_segments(vec![StoredSegment {
            id: "sg_1".to_owned(),
            seq: 1,
            start_s: 12.5,
            end_s: 14.5,
            text: "Hello from the client.".to_owned(),
            channel: "loopback".to_owned(),
            speaker_participant_id: None,
            speaker_label: Some("Others".to_owned()),
            speaker_pinned: false,
            speaker_source: "channel".to_owned(),
        }])
        .expect("seg");

    let gate = ScriptedConsentGate::with_insights_sequence(vec![]);
    // First attempt declined -> error & zero uploads
    gate.push_speaker_decision(ConsentDecision::declined("Canceled"));
    assert!(
        confirm_desktop_openai_speaker_pass(&gate, "m_spk", "Customer Call", &lb_wav)
            .await
            .is_err()
    );

    // Second attempt approved -> uploads ONLY system audio
    gate.push_speaker_decision(ConsentDecision::Approved);
    let grant = confirm_desktop_openai_speaker_pass(&gate, "m_spk", "Customer Call", &lb_wav)
        .await
        .expect("approved");

    let uploader = MockSpeakerUploader {
        uploaded: Mutex::new(Vec::new()),
        fail_with: Mutex::new(None),
    };

    let mix = tmp.path().join("mix.wav");
    std::fs::copy(&mic_wav, &mix).unwrap();
    assert_eq!(
        ow_meeting::playback::system_audio_track(tmp.path()),
        Some(lb_wav.clone())
    );
    assert!(
        confirm_desktop_openai_speaker_pass(&gate, "m_spk", "Customer Call", &mix)
            .await
            .is_err()
    );
    assert!(
        run_explicit_openai_speaker_pass(&grant, &store, &mix, &uploader)
            .await
            .is_err()
    );

    // Attempting to pass mic WAV is refused
    assert!(
        run_explicit_openai_speaker_pass(&grant, &store, &mic_wav, &uploader)
            .await
            .is_err()
    );
    assert!(uploader.uploaded.lock().unwrap().is_empty());

    // System audio succeeds and relabels the loopback segment
    let res = run_explicit_openai_speaker_pass(&grant, &store, &lb_wav, &uploader)
        .await
        .expect("speaker pass");
    assert_eq!(res.updated_segments, 1);
    assert_eq!(
        uploader.uploaded.lock().unwrap().as_slice(),
        std::slice::from_ref(&lb_wav)
    );
    assert_eq!(
        store.get_segment("sg_1").unwrap().speaker_label.as_deref(),
        Some("Speaker A")
    );

    // Provider error NEVER leaks raw body text (`a25-openai-speakers-desktop-only`)
    *uploader.fail_with.lock().unwrap() =
        Some("secret raw provider body with sk-secret12345678901234567890".to_owned());
    let err = run_explicit_openai_speaker_pass(&grant, &store, &lb_wav, &uploader)
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        format!("diarization error: {OPENAI_SPEAKER_FAILURE_MSG}")
    );
    assert!(!err.to_string().contains("secret"));
}
