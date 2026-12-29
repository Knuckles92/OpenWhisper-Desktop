//! Optional CPU verification against Python's actual WeSpeaker inference.
//! Only synthetic PCM is passed across the process boundary.

use ow_meeting::diarize::{MIN_EMBED_SAMPLES, OnnxWeSpeakerEmbedder, SpeakerEmbedder};
use std::path::PathBuf;
use std::process::Command;

fn samples(len: usize, seed: u32) -> Vec<f32> {
    let mut x = seed;
    (0..len)
        .map(|i| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = (x >> 16) as i16 as f32 / 32768.0;
            if i % 9000 < 1500 {
                return 0.;
            }
            let t = i as f32 / 16000.;
            let chirp = (std::f32::consts::TAU * t * (100. + (seed as f32 * 40.) * t)).sin();
            noise * (seed as f32 * 0.015) + chirp * 0.3
        })
        .collect()
}

#[test]
fn speaker_window_boundary_and_features_match_python() {
    use ow_meeting::diarize::{FakeSpeakerEmbedder, compute_fbank_80};
    let audio = samples(12800, 3);
    assert_eq!(MIN_EMBED_SAMPLES, audio.len());
    let fake = FakeSpeakerEmbedder::new();
    assert!(fake.embed(&audio[..12799]).unwrap().is_none());
    assert!(fake.embed(&audio).unwrap().is_some());
    let features = compute_fbank_80(&audio);
    assert_eq!(features.len(), 78);
    // Recorded from Python's compute_fbank + apply_cmn on the same PCM.
    for (frame, bin, reference) in [
        (0, 0, -29.909409),
        (17, 19, 7.3095455),
        (28, 45, 7.398244),
        (52, 60, 8.894594),
        (77, 79, 8.493749),
    ] {
        assert!((features[frame][bin] - reference).abs() < 0.0001);
    }
}

#[test]
#[ignore = "requires Python reference checkout, CPU ONNX Runtime and WeSpeaker model"]
fn native_we_speaker_matches_python_reference_vectors() {
    let path =
        |key: &str| PathBuf::from(std::env::var_os(key).unwrap_or_else(|| panic!("Set {key}")));
    let tmp = tempfile::tempdir().unwrap();
    let model = path("OPENWHISPER_TEST_WESPEAKER_ONNX");
    let cpu = OnnxWeSpeakerEmbedder::load(&path("OPENWHISPER_TEST_ORT_LIB"), &model).unwrap();
    assert!(!cpu.runtime_version().is_empty());
    assert!(cpu.embed(&samples(12799, 3)).unwrap().is_none());
    for (index, size) in [12800, 17011, 48000, 97625].into_iter().enumerate() {
        let audio = samples(size, index as u32 + 3);
        let vector = cpu.embed(&audio).unwrap().expect("speaker embedding");
        assert_eq!(vector.len(), 256);
        for (name, values) in [("audio", audio), ("embedding", vector)] {
            let bytes: Vec<_> = values.into_iter().flat_map(f32::to_le_bytes).collect();
            std::fs::write(tmp.path().join(format!("{name}_{index}.raw")), bytes).unwrap();
        }
    }
    let status = Command::new(path("OW_QT_PYTHON"))
        .current_dir(path("OW_QT_SOURCE"))
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("OPENWHISPER_SPEAKER_MODEL", &model)
        .env("QT_QPA_PLATFORM", "offscreen")
        .arg("-c").arg(r#"
import os, sys
from pathlib import Path
import numpy as np
root = Path(sys.argv[1])
vectors = {p.stem: np.fromfile(p, dtype='<f4') for p in root.glob('*.raw')}
np.savez(root / 'rust.npz', **vectors)
os.environ['OPENWHISPER_SPEAKER_PARITY_REF'] = str(root / 'rust.npz')
from meeting.diarize.fbank import compute_fbank, apply_cmn
from meeting.diarize.embedder import SpeakerEmbedder
features = apply_cmn(compute_fbank(vectors['audio_0']))
print('First, middle and last bins:', features[[0, 17, 28, 52, 77], [0, 19, 45, 60, 79]])
embedder = SpeakerEmbedder(os.environ['OPENWHISPER_SPEAKER_MODEL'])
for i in range(4):
    score = np.dot(embedder.embed(vectors[f'audio_{i}']), vectors[f'embedding_{i}'])
    print('Cosine similarity', i, score)
    assert score >= 0.999
import pytest
sys.exit(pytest.main(['-p','no:cacheprovider','-q','tests/test_meeting_diarize.py::test_embedding_parity_against_reference_vectors','--basetemp='+str(root / 'pytest')]))
"#)
        .arg(tmp.path()).status().unwrap();
    assert!(status.success());
}

use ow_db::{Database, MeetingsRepository};
use ow_engine::{CancellationToken, Transcript, backend::FakeSpeechBackend};
use ow_meeting::asr::{MeetingAsrConfig, MeetingAsrWorker};
use ow_meeting::capture::{AudioChannel, AudioFrame, FakeMeetingAudioPort};
use ow_meeting::consent::DenyAllConsentGate;
use ow_meeting::diarize::{FakeSpeakerEmbedder, LocalSpeakerModel, OnlineDiarizer};
use ow_meeting::engine::{MeetingEngine, MeetingEngineDeps, MeetingStartOptions};
use ow_meeting::state::{ActorType, MeetingStateStore};
use serde_json::json;
use std::sync::Arc;

fn worker() -> MeetingAsrWorker {
    let speech = Arc::new(FakeSpeechBackend::ready());
    speech.set_responder(|_, _| {
        Ok(Transcript {
            text: "The project review starts today.".into(),
            ..Default::default()
        })
    });
    MeetingAsrWorker::new(
        speech,
        MeetingAsrConfig {
            preview_enabled: false,
            ..Default::default()
        },
    )
}

fn meeting(repo: Arc<MeetingsRepository>, model: Arc<dyn SpeakerEmbedder>) -> MeetingEngine {
    MeetingEngine::new(MeetingEngineDeps {
        repo,
        audio_port: Arc::new(FakeMeetingAudioPort::new()),
        asr_worker: Arc::new(worker()),
        diarizer: Some(Arc::new(OnlineDiarizer::new(model))),
        consent_gate: Arc::new(DenyAllConsentGate),
        core_factory: None,
        read_sources: None,
        fast_judge: None,
    })
}

fn frame(start_s: f64, count: usize) -> AudioFrame {
    AudioFrame {
        channel: AudioChannel::Others,
        samples_16k: samples(count, 3),
        start_s,
        end_s: start_s + count as f64 / 16000.,
    }
}

#[tokio::test]
async fn names_pins_and_temporary_model_failures_do_not_follow_the_next_meeting() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let fake = Arc::new(FakeSpeakerEmbedder::new());
    let engine = meeting(repo.clone(), fake.clone());
    let cancel = CancellationToken::none();
    let options = MeetingStartOptions {
        spool_root: dir.path().to_owned(),
        speakers_enabled: true,
        ..Default::default()
    };
    let m1 = engine.start(options.clone()).await.unwrap();
    fake.push_embedding(vec![1., 0.]);
    let first = engine
        .ingest_frame(&frame(0., 16000), &cancel)
        .await
        .unwrap();
    let line = &first.committed_segments[0];
    assert_eq!(line.speaker_participant_id.as_deref(), Some("spk_1"));
    let edit = |op| {
        engine
            .apply_client_action(ActorType::Host, None, op)
            .unwrap()[0]
            .ok
    };
    assert!(edit(
        json!({"op":"rename_participant", "id":"spk_1","display_name":"Taylor"})
    ));
    assert!(!edit(
        json!({"op":"reassign_segment_speaker","segment_id":line.id, "participant_id":"missing"})
    ));
    assert!(edit(
        json!({"op":"upsert_participant","id":"p_temp","kind":"others_cluster","display_name":"Temporary"})
    ));
    assert!(edit(
        json!({"op":"reassign_segment_speaker","segment_id":line.id,"participant_id":"p_temp"})
    ));
    let store = engine.active_store().unwrap();
    assert!(store.segments()[0].speaker_pinned);
    assert!(engine.undo(store.snapshot().seq, None).unwrap().ok);
    assert!(!store.segments()[0].speaker_pinned);
    fake.push_embedding(vec![1., 0.]);
    let later = engine
        .ingest_frame(&frame(1., 16000), &cancel)
        .await
        .unwrap();
    assert_eq!(
        later.committed_segments[0].speaker_label.as_deref(),
        Some("Taylor")
    );
    engine.end(&cancel).await.unwrap();
    let saved = MeetingStateStore::open_from_db(repo.clone(), &m1.meeting_id).unwrap();
    assert!(
        saved
            .segments()
            .iter()
            .all(|s| s.speaker_label.as_deref() == Some("Taylor"))
    );

    engine.start(options.clone()).await.unwrap();
    let short = engine
        .ingest_frame(&frame(0., 8000), &cancel)
        .await
        .unwrap();
    assert!(short.committed_segments[0].speaker_participant_id.is_none());
    fake.fail_next_call();
    let degraded = engine
        .ingest_frame(&frame(0.5, 16000), &cancel)
        .await
        .unwrap();
    assert!(
        degraded.committed_segments[0]
            .speaker_participant_id
            .is_none()
    );
    engine.end(&cancel).await.unwrap();

    let m3 = engine.start(options).await.unwrap();
    fake.push_embedding(vec![0., 1.]);
    let new = engine
        .ingest_frame(&frame(0., 16000), &cancel)
        .await
        .unwrap();
    assert_eq!(
        new.committed_segments[0].speaker_label.as_deref(),
        Some("Speaker 1")
    );
    engine.end(&cancel).await.unwrap();
    let stored = MeetingStateStore::open_from_db(repo, &m3.meeting_id).unwrap();
    assert_eq!(
        stored.segments()[0].speaker_participant_id.as_deref(),
        Some("spk_1")
    );
}

#[tokio::test]
#[ignore = "requires CPU ONNX Runtime and WeSpeaker on disk"]
async fn end_and_retry_label_system_audio_with_local_model_and_keep_human_pins() {
    use ow_meeting::refinalize::RefinalizeCoordinator;
    let dir = tempfile::tempdir().unwrap();
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let live = Arc::new(FakeSpeakerEmbedder::new());
    live.set_available(false);
    let cpu = Arc::new(LocalSpeakerModel::new(|_| {
        Some((
            std::env::var_os("OPENWHISPER_TEST_ORT_LIB")?.into(),
            std::env::var_os("OPENWHISPER_TEST_WESPEAKER_ONNX")?.into(),
        ))
    }));
    let asr = Arc::new(worker().with_local_speakers(cpu));
    let engine = meeting(repo.clone(), live).with_saved_asr(asr.clone());
    let cancel = CancellationToken::none();
    let session = engine
        .start(MeetingStartOptions {
            spool_root: dir.path().to_owned(),
            speakers_enabled: true,
            redecode_at_end: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let id = &session.meeting_id;
    let live = engine
        .ingest_frame(&frame(12., 32000), &cancel)
        .await
        .unwrap();
    assert!(live.committed_segments[0].speaker_participant_id.is_none());
    let outcome = engine.end(&cancel).await.unwrap();
    assert_eq!(
        outcome.finalization.status, "complete",
        "{:?}",
        outcome.finalization
    );
    assert!(
        outcome
            .finalization
            .steps
            .iter()
            .any(|s| s.key == "speaker_id" && s.status == "done")
    );
    let reopen = || MeetingStateStore::open_from_db(repo.clone(), id).unwrap();
    let saved = reopen();
    let lines = saved.segments();
    assert_eq!(
        lines[0].speaker_participant_id.as_deref(),
        Some("spk_1"),
        "{lines:?}"
    );
    assert!((lines[0].start_s - 12.).abs() < 0.01);
    let ops = [
        json!({"op":"upsert_participant","id":"p_taylor","kind":"others_cluster","display_name":"Taylor"}),
        json!({"op":"reassign_segment_speaker","segment_id":lines[0].id,"participant_id":"p_taylor"}),
    ];
    assert!(
        saved
            .apply(ActorType::Host, None, &ops)
            .iter()
            .all(|o| o.ok)
    );
    let retry = RefinalizeCoordinator::new()
        .rerun_redecode(repo.clone(), id, &dir.path().join(id), &asr, &cancel)
        .unwrap();
    assert!(retry.ok);
    let line = &reopen().segments()[0];
    assert!(line.speaker_pinned);
    assert_eq!(line.speaker_participant_id.as_deref(), Some("p_taylor"));
    assert_eq!(line.speaker_label.as_deref(), Some("Taylor"));
}
