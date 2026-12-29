//! Follow a single dictation's journal PCM, decoding complete, deterministic
//! windows while the speaker is still recording (A05-25). The saved WAV is
//! authoritative. No speculative result is ever emitted as a live preview.

use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::backend::{
    MAX_WINDOW_SAMPLES, ReadyState, SpeechBackend, TranscribeOptions, split_window_point,
};
use crate::scheduler::{SpeechJob, SpeechLane, SpeechScheduler};
use crate::{CancellationSource, EngineKind, audible, join_texts};

const POLL: Duration = Duration::from_secs(1);
const CANCEL_CHECK: Duration = Duration::from_millis(50);

/// The CRC includes the lookahead that chose the cut. The strong digest
/// covers exactly the PCM decoded for this window, at its original offset.
#[derive(PartialEq, Eq)]
struct WindowStamp {
    start: usize,
    len: usize,
    crc: u32,
    digest: [u8; 32],
}

fn window(pcm: &[i16], start: usize) -> (WindowStamp, Vec<f32>) {
    debug_assert_eq!(pcm.len(), MAX_WINDOW_SAMPLES);
    let mut audio = normalized(pcm);
    let len = split_window_point(&audio);
    audio.truncate(len);
    let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
    let stamp = WindowStamp {
        start,
        len,
        crc: crc32fast::hash(&bytes),
        digest: Sha256::digest(&bytes[..len * 2]).into(),
    };
    (stamp, audio)
}

fn normalized(pcm: &[i16]) -> Vec<f32> {
    pcm.iter().map(|&s| f32::from(s) / 32768.0).collect()
}

struct Decoded {
    stamp: WindowStamp,
    text: String,
}

struct Plan {
    local: Arc<dyn SpeechBackend>,
    scheduler: Arc<SpeechScheduler>,
    backend_generation: u64,
    queue_generation: u64,
    is_current: Box<dyn Fn() -> bool + Send + Sync>,
    options: TranscribeOptions,
}

impl Plan {
    fn current(&self) -> bool {
        if self.options.cancel.is_canceled()
            || self.scheduler.generation() != self.queue_generation
            || !(self.is_current)()
        {
            return false;
        }
        let info = self.local.runtime_info();
        info.state == ReadyState::Ready && info.generation == self.backend_generation
    }

    fn decode(&self, samples: Vec<f32>, options: &TranscribeOptions) -> Option<String> {
        if !self.current() || options.cancel.is_canceled() {
            return None;
        }
        if !audible(&samples) {
            return Some(String::new());
        }
        let job = SpeechJob {
            lane: SpeechLane::Dictation,
            pcm_16k: samples,
            options: options.clone(),
            coalesce_key: None,
            progress_cb: None,
        };
        let result = self
            .scheduler
            .submit_to(job, Some(self.local.clone()))
            .wait()
            .ok()?;
        self.current().then_some(result.text)
    }

    fn follow(
        &self,
        read: impl Fn(usize, usize) -> Option<Vec<i16>>,
        stop: mpsc::Receiver<()>,
    ) -> Option<Vec<Decoded>> {
        let mut offset = 0;
        let mut decoded = Vec::new();
        while matches!(stop.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            let Some(pcm) = read(offset, MAX_WINDOW_SAMPLES) else {
                break;
            };
            if pcm.is_empty() {
                if !matches!(
                    stop.recv_timeout(POLL),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    break;
                }
                continue;
            }
            if pcm.len() != MAX_WINDOW_SAMPLES {
                return None;
            }
            let (stamp, audio) = window(&pcm, offset);
            if !matches!(stop.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                break;
            }
            let text = self.decode(audio, &self.options)?;
            offset += stamp.len;
            decoded.push(Decoded { stamp, text });
        }
        (!decoded.is_empty()).then_some(decoded)
    }
}

/// Owned by one take, independent of the optional live preview. Dropping
/// releases the polling thread without waiting on a blocked speech engine.
pub struct IncrementalDictation {
    plan: Arc<Plan>,
    cancel: CancellationSource,
    stop: mpsc::Sender<()>,
    result: mpsc::Receiver<Option<Vec<Decoded>>>,
}

impl IncrementalDictation {
    /// Native streams already own the decoder. Only models explicitly
    /// certified for independent file windows can take this path.
    pub fn supported(local: &dyn SpeechBackend, preview_enabled: bool) -> bool {
        let info = local.runtime_info();
        info.state == ReadyState::Ready
            && !matches!(info.engine, EngineKind::Remote | EngineKind::Cloud)
            && !(preview_enabled && local.capabilities().native_streaming)
            && info
                .model_key
                .as_deref()
                .and_then(ow_core::catalog::find_speech_model)
                .is_some_and(|m| {
                    m.incremental
                        && matches!(
                            m.backend,
                            "parakeet"
                                | "parakeet_mlx"
                                | "parakeet_unified"
                                | "nemotron"
                                | "cohere_transcribe"
                        )
                })
    }

    pub fn start(
        local: Arc<dyn SpeechBackend>,
        scheduler: Arc<SpeechScheduler>,
        mut options: TranscribeOptions,
        preview_enabled: bool,
        is_current: impl Fn() -> bool + Send + Sync + 'static,
        read: impl Fn(usize, usize) -> Option<Vec<i16>> + Send + 'static,
    ) -> Option<Self> {
        if !Self::supported(local.as_ref(), preview_enabled) || !is_current() {
            return None;
        }
        let cancel = CancellationSource::new();
        options.cancel = options.cancel.linked(&cancel);
        let plan = Arc::new(Plan {
            backend_generation: local.runtime_info().generation,
            queue_generation: scheduler.generation(),
            local,
            scheduler,
            options,
            is_current: Box::new(is_current),
        });
        let worker = plan.clone();
        let (stop, signal) = mpsc::channel();
        let (tx, result) = mpsc::channel();
        thread::Builder::new()
            .name("ow-incremental".to_owned())
            .spawn(move || {
                let _ = tx.send(worker.follow(read, signal));
            })
            .ok()?;
        Some(Self {
            plan,
            cancel,
            stop,
            result,
        })
    }

    /// Stop following before reading the final WAV. A window already queued
    /// may finish, but the worker must not start on the next one.
    pub fn stop(&self) {
        let _ = self.stop.send(());
    }

    /// None means the caller must use the ordinary whole-file path. This is
    /// deliberately all-or-nothing, including after a failed tail decode.
    pub fn finish(self, saved: &[i16], options: &TranscribeOptions) -> Option<String> {
        self.stop();
        if saved.len() < MAX_WINDOW_SAMPLES
            || self.plan.options.language != options.language
            || self.plan.options.phrases != options.phrases
        {
            return None;
        }
        let decoded = loop {
            if !self.plan.current() || options.cancel.is_canceled() {
                return None;
            }
            match self.result.recv_timeout(CANCEL_CHECK) {
                Ok(value) => break value?,
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        };
        let mut texts = Vec::with_capacity(decoded.len() + 1);
        let mut offset = 0;
        for piece in decoded {
            if options.cancel.is_canceled() {
                return None;
            }
            let (stamp, _) = window(saved.get(offset..offset + MAX_WINDOW_SAMPLES)?, offset);
            if stamp != piece.stamp {
                return None;
            }
            offset += stamp.len;
            texts.push(piece.text);
        }
        let early = texts.len();
        while offset < saved.len() {
            let end = saved.len().min(offset + MAX_WINDOW_SAMPLES);
            let mut audio = normalized(&saved[offset..end]);
            let len = split_window_point(&audio);
            audio.truncate(len);
            texts.push(self.plan.decode(audio, options)?);
            offset += len;
        }
        if !self.plan.current() || options.cancel.is_canceled() {
            return None;
        }
        tracing::info!(
            early,
            remaining = texts.len() - early,
            "Reused verified local dictation windows"
        );
        Some(join_texts(&texts))
    }
}

impl Drop for IncrementalDictation {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{FakeSpeechBackend, ModelLoadConfig};
    use crate::{EngineError, Transcript};
    use std::sync::atomic::{AtomicBool, Ordering};

    // Signal when the worker has processed all available windows. No timing
    // assumptions about how quickly CI can fingerprint half a million samples.
    fn follow(local: &Arc<FakeSpeechBackend>, source: &[i16]) -> IncrementalDictation {
        let pcm = source.to_vec();
        let (done, observed) = mpsc::channel();
        let session = IncrementalDictation::start(
            local.clone(),
            Arc::new(SpeechScheduler::new(local.clone())),
            TranscribeOptions::default(),
            false,
            || true,
            move |start, len| match pcm.get(start..start + len) {
                Some(part) => Some(part.to_vec()),
                None => {
                    let _ = done.send(());
                    None
                }
            },
        )
        .unwrap();
        observed.recv_timeout(Duration::from_secs(8)).unwrap();
        session
    }

    #[test]
    fn decodes_completed_windows_then_only_the_saved_tail_and_joins_nonempty_words() {
        let local = Arc::new(FakeSpeechBackend::ready());
        let mut pcm = vec![780; 61 * 16000];
        // Force cuts at 25s and 53s, independent of the capture's block size.
        pcm[398400..400000].fill(0);
        pcm[846400..848000].fill(0);
        let (send, received) = mpsc::channel();
        local.set_responder(move |samples, _| {
            send.send(samples.len()).unwrap();
            Ok(Transcript {
                text: match samples.len() {
                    400_000 => " First ",
                    448_000 => "  ",
                    136_000 => " last.",
                    _ => "wrong",
                }
                .into(),
                ..Default::default()
            })
        });
        let session = follow(&local, &pcm);
        assert_eq!(received.try_iter().collect::<Vec<_>>(), [400000, 448000]);
        pcm.extend([0; 8000]);
        assert_eq!(
            session.finish(&pcm, &TranscribeOptions::default()).unwrap(),
            "First last."
        );
        assert_eq!(received.try_iter().collect::<Vec<_>>(), [136000]);
    }

    #[test]
    fn verifies_the_saved_samples_cut_lookahead_length_context_and_generation() {
        let local = Arc::new(FakeSpeechBackend::ready());
        let pcm = vec![300; MAX_WINDOW_SAMPLES];
        let options = TranscribeOptions::default();
        for index in [7, MAX_WINDOW_SAMPLES - 1] {
            let mut damaged = pcm.clone();
            damaged[index] += 1;
            assert!(follow(&local, &pcm).finish(&damaged, &options).is_none());
        }
        assert!(follow(&local, &pcm).finish(&pcm[1..], &options).is_none());
        for changed in [
            TranscribeOptions {
                language: Some("de".into()),
                ..Default::default()
            },
            TranscribeOptions {
                phrases: vec!["OpenWhisper".into()],
                ..Default::default()
            },
        ] {
            assert!(follow(&local, &pcm).finish(&pcm, &changed).is_none());
        }
        let before_reload = follow(&local, &pcm);
        local.load_model(ModelLoadConfig::default()).unwrap();
        assert!(before_reload.finish(&pcm, &options).is_none());
        assert_eq!(local.transcribe_calls(), 6);
    }

    #[test]
    fn silent_windows_skip_inference_and_failed_tails_reject_the_entire_prefix() {
        let local = Arc::new(FakeSpeechBackend::ready());
        let mut pcm = vec![0; MAX_WINDOW_SAMPLES];
        assert!(
            follow(&local, &pcm[1..])
                .finish(&pcm, &TranscribeOptions::default())
                .is_none()
        );
        let session = follow(&local, &pcm);
        assert_eq!(
            session.finish(&pcm, &TranscribeOptions::default()),
            Some(String::new())
        );
        assert_eq!(local.transcribe_calls(), 0);
        pcm.fill(2048);
        let session = follow(&local, &pcm);
        local.push_response(Err(EngineError::Inference("tail error".into())));
        assert!(
            session
                .finish(&pcm, &TranscribeOptions::default())
                .is_none()
        );
        assert_eq!(local.transcribe_calls(), 2);
    }

    #[test]
    fn job_stays_on_the_original_local_backend_and_route_change_rejects_the_result() {
        let local = Arc::new(FakeSpeechBackend::ready());
        let destination = Arc::new(FakeSpeechBackend::ready());
        let current = Arc::new(AtomicBool::new(true));
        let valid = current.clone();
        let (ready, rx) = mpsc::channel();
        local.set_responder(move |_, _| {
            ready.send(()).unwrap();
            Ok(Transcript::default())
        });
        let session = IncrementalDictation::start(
            local.clone(),
            Arc::new(SpeechScheduler::new(destination.clone())),
            TranscribeOptions::default(),
            false,
            move || valid.load(Ordering::Acquire),
            |start, n| (start == 0).then(|| vec![900; n]),
        )
        .unwrap();
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        current.store(false, Ordering::Release);
        assert!(
            session
                .finish(
                    &vec![900; MAX_WINDOW_SAMPLES],
                    &TranscribeOptions::default()
                )
                .is_none()
        );
        assert_eq!(local.transcribe_calls(), 1);
        assert_eq!(destination.transcribe_calls(), 0);
    }

    #[test]
    fn cancel_while_finishing_interrupts_the_in_flight_window() {
        let local = Arc::new(FakeSpeechBackend::ready());
        let scheduler = Arc::new(SpeechScheduler::new(local.clone()));
        local.set_latency(Duration::from_secs(8));
        let session = IncrementalDictation::start(
            local.clone(),
            scheduler.clone(),
            TranscribeOptions::default(),
            false,
            || true,
            |_, n| Some(vec![800; n]),
        )
        .unwrap();
        let start = std::time::Instant::now();
        while local.transcribe_calls() == 0 {
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(10));
        }
        let source = CancellationSource::new();
        let opts = TranscribeOptions {
            cancel: source.token(),
            ..Default::default()
        };
        let start = std::time::Instant::now();
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(30));
                source.cancel();
            });
            assert!(
                session
                    .finish(&vec![800; MAX_WINDOW_SAMPLES], &opts)
                    .is_none()
            );
        });
        drop(scheduler);
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
