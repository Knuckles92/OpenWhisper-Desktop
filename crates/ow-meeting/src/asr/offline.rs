//! Post-meeting windows mirror meeting/asr/offline.py and capture/spool.py.
//! Plan only the sample ranges, then decode one window at a time.

use std::fs::File;
use std::io::BufReader;
use std::ops::Range;
use std::path::Path;

use ow_engine::{CancellationToken, EngineError, TARGET_SAMPLE_RATE};
use serde::Deserialize;

use super::{MeetingAsrWorker, offline_segment_id};
use crate::capture::{
    AudioChannel, AudioFrame, SessionWav, SpoolManifest, pcm16_le_to_f32, resample_to_16k,
};
use crate::error::{MeetingError, MeetingResult};
use crate::state::StoredSegment;

const TARGET_SECONDS: usize = 15;
const MAX_SECONDS: usize = 25;
const QUIET_FRAMES: usize = 14; // 700 ms in 50 ms steps
const QUIET_RMS: u64 = 300;

fn first_quiet_end(samples: &[u8], hop: usize) -> Option<usize> {
    let mut energy = [0_u64; QUIET_FRAMES];
    let mut sum = 0;
    let limit = QUIET_RMS * QUIET_RMS * (QUIET_FRAMES * hop) as u64;
    for (i, frame) in samples.chunks_exact(hop * 2).enumerate() {
        let slot = &mut energy[i % QUIET_FRAMES];
        sum -= *slot;
        *slot = frame
            .as_chunks::<2>()
            .0
            .iter()
            .map(|bytes| {
                let sample = i64::from(i16::from_le_bytes(*bytes));
                (sample * sample) as u64
            })
            .sum();
        sum += *slot;
        if i + 1 >= QUIET_FRAMES && sum < limit {
            return Some((i + 1) * hop);
        }
    }
    None
}

fn windows(wav: &mut SessionWav, cancel: &CancellationToken) -> MeetingResult<Vec<Range<usize>>> {
    let rate = wav.rate as usize;
    let hop = ((f64::from(wav.rate) * 0.05).round_ties_even() as usize).max(1);
    let skip = (TARGET_SECONDS * rate).div_ceil(hop) * hop;
    let mut start = 0;
    let mut ranges = Vec::new();
    while start < wav.samples {
        cancel.check()?;
        let cap = (start + MAX_SECONDS * rate).min(wav.samples);
        // No window may end in the first 15s. Seek over those samples so
        // we can report the exact window count without decoding them twice.
        let scan = start + skip;
        let mut end = cap;
        if scan + hop * QUIET_FRAMES <= cap {
            let pcm = wav.read(scan..cap)?;
            if let Some(offset) = first_quiet_end(&pcm, hop) {
                end = scan + offset;
            }
        }
        ranges.push(start..end);
        start = end;
    }
    Ok(ranges)
}

#[derive(Deserialize)]
struct SessionMeta {
    origin_s: f64,
}

/// Python stores the meeting time of sample zero in a per-channel sidecar.
/// Native Rust recordings keep the first start time in the spool manifest.
pub(crate) fn origin(path: &Path, channel: AudioChannel) -> f64 {
    let Some(dir) = path.parent() else { return 0.0 };
    let name = channel.wire_name();
    if let Ok(file) = File::open(dir.join(format!("{name}_session.json")))
        && let Ok(meta) = serde_json::from_reader::<_, SessionMeta>(BufReader::new(file))
        && meta.origin_s.is_finite()
        && meta.origin_s > 0.0
    {
        return meta.origin_s;
    }
    File::open(dir.join("manifest.json"))
        .ok()
        .and_then(|f| serde_json::from_reader::<_, SpoolManifest>(BufReader::new(f)).ok())
        .and_then(|m| {
            m.chunks
                .into_iter()
                .filter(|c| c.channel == name)
                .map(|c| c.start_s)
                .filter(|s| s.is_finite() && *s >= 0.0)
                .min_by(f64::total_cmp)
        })
        .unwrap_or(0.0)
}

impl MeetingAsrWorker {
    pub(super) fn decode_session(
        &self,
        meeting_id: &str,
        channel: AudioChannel,
        path: &Path,
        cancel: &CancellationToken,
        progress: &mut impl FnMut(String),
    ) -> MeetingResult<Vec<StoredSegment>> {
        cancel.check()?;
        let mut wav = SessionWav::open(path)?;
        let origin = origin(path, channel);
        let label = match channel {
            AudioChannel::Me => "Microphone",
            AudioChannel::Others => "System Audio",
        };
        let ranges = windows(&mut wav, cancel)?;
        let total = ranges.len();
        let mut decoded = Vec::new();
        for (index, range) in ranges.into_iter().enumerate() {
            cancel.check()?;
            let current = index + 1;
            let start_s = origin + range.start as f64 / f64::from(wav.rate);
            let end_s = origin + range.end as f64 / f64::from(wav.rate);
            progress(format!(
                "{label}: decoding window {current}/{total} ({start_s:.1}s - {end_s:.1}s)"
            ));
            cancel.check()?;
            let samples = pcm16_le_to_f32(&wav.read(range)?);
            let samples_16k = if wav.rate == TARGET_SAMPLE_RATE {
                samples
            } else {
                resample_to_16k(&samples, wav.rate)
            };
            let frame = AudioFrame {
                channel,
                samples_16k,
                start_s,
                end_s,
            };
            let result = self.decode_frame(&frame, cancel, |start, ordinal| {
                offline_segment_id(meeting_id, channel.wire_name(), start, ordinal)
            });
            cancel.check()?;
            match result {
                Ok(segments) => decoded.extend(segments.into_iter().filter(|s| s.end_s > start_s)),
                Err(err @ MeetingError::Engine(EngineError::Canceled)) => return Err(err),
                Err(err) => {
                    return Err(MeetingError::Capture(format!(
                        "Offline ASR failed for {} window {current}/{total} at {start_s:.1}s: {err}",
                        channel.wire_name()
                    )));
                }
            }
        }
        Ok(decoded)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::{MeetingAsrConfig, stable_segment_id};
    use crate::capture::write_wav_from_pcm16_bytes;
    use ow_engine::{
        CancellationSource, Transcript, TranscriptSegment, backend::FakeSpeechBackend,
    };
    use std::sync::{Arc, Mutex};

    fn track(dir: &Path, rate: usize) -> std::path::PathBuf {
        let path = dir.join("mic_session.wav");
        let mut samples = vec![4000i16; 57 * rate];
        samples[16 * rate..17 * rate].fill(299);
        // Exactly 300 is not quiet. Continuous audio must stop at 25s.
        samples[34 * rate..36 * rate].fill(300);
        let pcm: Vec<_> = samples.iter().flat_map(|v| v.to_le_bytes()).collect();
        write_wav_from_pcm16_bytes(&path, &pcm, rate as u32).unwrap();
        std::fs::write(dir.join("mic_session.json"), r#"{"origin_s":2.5}"#).unwrap();
        path
    }

    #[test]
    fn meeting_language_is_pinned_for_live_and_end_but_rerun_reads_the_new_choice() {
        use crate::state::{MeetingState, MeetingStateStore};

        let tmp = tempfile::tempdir().unwrap();
        let path = track(tmp.path(), 16_000);
        let calls = Arc::new(Mutex::new(Vec::new()));
        let observed = calls.clone();
        let backend = Arc::new(FakeSpeechBackend::ready());
        backend.set_responder(move |_, options| {
            observed
                .lock()
                .unwrap()
                .push(options.language.clone().unwrap());
            Ok(Transcript {
                text: "Bonjour tout le monde".into(),
                ..Default::default()
            })
        });
        let mut settings = ow_core::settings::MeetingSettings {
            meeting_language: "fr".into(),
            ..Default::default()
        };
        let snapshot = settings.meeting_language.clone();
        let factory = MeetingAsrWorker::new(backend.clone(), MeetingAsrConfig::default());
        let store = Arc::new(MeetingStateStore::new(
            MeetingState::new("test", "Title"),
            None,
        ));
        let live = factory.for_session(&store).with_language(Some(&snapshot));
        settings.meeting_language = "de".into();
        let cancel = CancellationToken::none();
        let frame = AudioFrame {
            channel: AudioChannel::Me,
            start_s: 0.,
            end_s: 1.,
            samples_16k: vec![0.4; 16_000],
        };
        live.preview_window(&frame.samples_16k, &cancel).unwrap();
        live.transcribe_chunk(&frame, &cancel).unwrap();
        factory
            .for_saved_audio(false, false)
            .with_language(Some(&snapshot))
            .offline_redecode(Some(&path), None, &[], &cancel)
            .unwrap();
        assert_eq!(*calls.lock().unwrap(), ["fr"; 5]);
        let saved = MeetingAsrWorker::new(backend, MeetingAsrConfig::for_rerun(&settings));
        saved
            .offline_redecode(Some(&path), None, &[], &cancel)
            .unwrap();
        assert_eq!(&calls.lock().unwrap()[5..], ["de"; 3]);
        factory.transcribe_chunk(&frame, &cancel).unwrap();
        assert_eq!(calls.lock().unwrap().last().unwrap(), "auto");
    }

    #[test]
    fn offline_windows_and_evidence_match_python_across_sample_rates() {
        // Values from meeting/asr/offline.py and meeting/asr/engine.py.
        assert_eq!(
            stable_segment_id("m_saved", 23, 1),
            "sg_82aecca9441f94e74162"
        );
        assert_eq!(
            offline_segment_id("m_saved", "mic", 0.0625, 1),
            "sg_39fe5c56f96ce80f85f0"
        );
        for rate in [8000, 16_000, 44_100] {
            let tmp = tempfile::tempdir().unwrap();
            let path = track(tmp.path(), rate);
            let lengths = Arc::new(Mutex::new(Vec::new()));
            let observed = lengths.clone();
            let backend = Arc::new(FakeSpeechBackend::ready());
            backend.set_responder(move |samples, _| {
                observed.lock().unwrap().push(samples.len());
                Ok(Transcript {
                    segments: vec![
                        TranscriptSegment {
                            text: "[music]".into(),
                            start_s: 0.,
                            end_s: 0.1,
                        },
                        TranscriptSegment {
                            text: "Keep this phrase".into(),
                            start_s: 0.125,
                            end_s: 1.,
                        },
                    ],
                    ..Default::default()
                })
            });
            let worker = MeetingAsrWorker::new(backend, MeetingAsrConfig::default());
            let mut steps = Vec::new();
            let out = worker
                .redecode_meeting(
                    "m_saved",
                    Some(&path),
                    None,
                    &[],
                    &CancellationToken::none(),
                    |msg| steps.push(msg),
                )
                .unwrap();
            assert_eq!(*lengths.lock().unwrap(), [267200, 400000, 244800]);
            assert_eq!(steps.len(), 3);
            assert_eq!(steps[1], "Microphone: decoding window 2/3 (19.2s - 44.2s)");
            assert_eq!(
                out.segments
                    .iter()
                    .map(|s| s.id.as_str())
                    .collect::<Vec<_>>(),
                [
                    "sg_9b675d9dd49cbecb5a93",
                    "sg_fb083fbb09ebcd03de47",
                    "sg_679b95795633f0de977d"
                ]
            );
            assert!((out.segments[2].start_s - 44.325).abs() < 1e-8);
        }
    }

    #[test]
    fn a_failed_middle_window_and_cancellation_do_not_publish_partial_results() {
        let tmp = tempfile::tempdir().unwrap();
        let path = track(tmp.path(), 8000);
        let backend = Arc::new(FakeSpeechBackend::ready());
        backend.push_response(Ok(Transcript {
            text: "First part".into(),
            ..Default::default()
        }));
        backend.push_response(Err(EngineError::Inference("could not decode".into())));
        let worker = MeetingAsrWorker::new(backend.clone(), MeetingAsrConfig::default());
        let err = worker
            .offline_redecode(Some(&path), None, &[], &CancellationToken::none())
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("Offline ASR failed for mic window 2/3 at 19.2s")
        );
        assert_eq!(backend.transcribe_calls(), 2);

        let cancel = CancellationSource::new();
        let mut count = 0;
        let result =
            worker.redecode_meeting("m_saved", Some(&path), None, &[], &cancel.token(), |_| {
                count += 1;
                if count == 2 {
                    cancel.cancel();
                }
            });
        assert!(matches!(
            result,
            Err(MeetingError::Engine(EngineError::Canceled))
        ));
        assert_eq!(backend.transcribe_calls(), 3);
    }
}
