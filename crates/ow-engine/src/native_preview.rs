//! Live dictation with one stateful native decoder per recording. Only the
//! speech worker may touch the model. The preview thread waits for at most
//! one request at a time, so a slow preview never fills the speech job queue.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use crate::backend::{ReadyState, RuntimeInfo, SpeechBackend};
use crate::{CancellationSource, EngineError, EngineKind, TARGET_SAMPLE_RATE};

const RATE: usize = TARGET_SAMPLE_RATE as usize;
const UPDATE: usize = RATE * 3 / 4;
// A partial update still occupies one queue slot. Cover at least ten seconds.
const QUEUE: usize = (RATE * 10).div_ceil(UPDATE);
const FINISH_TIMEOUT: Duration = Duration::from_secs(5);

/// Original NeMo events for peers that consume per-utterance timing.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StreamUtterance {
    pub text: String,
    pub is_final: bool,
    pub end_s: f64,
    pub words: Vec<crate::WordTimestamp>,
}

/// An entire revision. The seam may be in the middle of a word.
#[derive(Debug, Default, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StreamUpdate {
    pub committed: String,
    pub tentative: String,
    pub received_ms: i64,
    pub is_final: bool,
    pub utterances: Option<Vec<StreamUtterance>>,
}

impl StreamUpdate {
    pub fn display(&self) -> String {
        format!("{}{}", self.committed, self.tentative)
            .trim()
            .to_owned()
    }
}

/// Nemotron publishes whole utterances. Each interim replaces the previous
/// guess, and a final (including a silent endpoint) clears the guess.
#[derive(Default)]
pub(crate) struct NemoTranscript {
    committed: String,
    partial: String,
    received_ms: i64,
}

impl NemoTranscript {
    pub(crate) fn apply(&mut self, text: &str, is_final: bool, end_seconds: f32) {
        let text = text.trim();
        self.received_ms = self
            .received_ms
            .max((f64::from(end_seconds) * 1000.).round() as i64);
        self.partial.clear();
        if is_final {
            if !text.is_empty() {
                if !self.committed.is_empty() {
                    self.committed.push(' ');
                }
                self.committed.push_str(text);
            }
        } else {
            if !text.is_empty() && !self.committed.is_empty() {
                self.partial.push(' ');
            }
            self.partial.push_str(text);
        }
    }

    pub(crate) fn snapshot(&self, finish: bool) -> StreamUpdate {
        StreamUpdate {
            committed: self.committed.clone(),
            tentative: self.partial.clone(),
            received_ms: self.received_ms,
            is_final: finish,
            utterances: None,
        }
    }
}

/// A proxy to a single decoder stream. Dropping an unfinished stream cancels it.
pub trait NativeStream: Send {
    fn push(&mut self, samples: Vec<f32>, finish: bool) -> Result<StreamUpdate, EngineError>;

    /// Remote streams may wait on a busy host. Discarding a preview must
    /// interrupt that wait before the next batch can leave the device.
    fn set_cancellation_token(&mut self, _cancel: crate::CancellationToken) {}

    /// A paired client can request a specific language and the native timing
    /// events. Line-based engines already report a complete revision.
    fn push_for_peer(
        &mut self,
        samples: Vec<f32>,
        finish: bool,
        _language: &str,
    ) -> Result<StreamUpdate, EngineError> {
        self.push(samples, finish)
    }
}

pub(crate) fn supports_native(info: &RuntimeInfo) -> bool {
    info.state == ReadyState::Ready
        && info
            .model_key
            .as_deref()
            .and_then(ow_core::catalog::find_speech_model)
            .is_some_and(|model| {
                model.native_stream_preview
                    && model.streaming
                    && matches!(
                        (info.engine, model.backend),
                        (EngineKind::TranscribeCpp, "parakeet_unified")
                            | (EngineKind::Nemotron, "nemotron")
                            | (EngineKind::Remote, "parakeet_unified" | "nemotron")
                    )
            })
}

/// Final results are consumed by the owning dictation, never cached across jobs.
pub struct FinishedStream {
    backend: Arc<dyn SpeechBackend>,
    generation: u64,
    text: String,
    heard_ms: i64,
}

impl FinishedStream {
    /// The recording may display its own flushed preview as an unsaved
    /// fallback even when a short recording still needs a full decode.
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn into_transcript(
        self,
        active: &Arc<dyn SpeechBackend>,
        pcm: &[i16],
        dropped: u64,
    ) -> Option<String> {
        if !Arc::ptr_eq(active, &self.backend) || dropped != 0 || pcm.len() < 30 * RATE {
            return None;
        }
        let info = active.runtime_info();
        if info.generation != self.generation
            || !supports_native(&info)
            || !info
                .model_key
                .as_deref()
                .and_then(ow_core::catalog::find_speech_model)
                .is_some_and(|model| model.stream_final)
            || self.text.trim().is_empty()
            || self.heard_ms < 0
            || (self.heard_ms as u64)
                .saturating_mul(16)
                .abs_diff(pcm.len() as u64)
                > (RATE / 10) as u64
            || !pcm
                .iter()
                .any(|&s| f32::from(s).abs() > crate::SILENCE_PEAK * 32768.)
        {
            return None;
        }
        tracing::info!(
            received_ms = self.heard_ms,
            "Using completed native dictation stream"
        );
        Some(self.text)
    }
}

enum Batch {
    Audio(Vec<f32>),
    Finish(Vec<f32>),
}

pub struct NativePreview {
    tx: mpsc::SyncSender<Batch>,
    result: mpsc::Receiver<StreamUpdate>,
    cancel: CancellationSource,
    pending: Vec<f32>,
    dropped: bool,
    backend: Arc<dyn SpeechBackend>,
    generation: u64,
}

impl NativePreview {
    pub fn start(
        backend: Arc<dyn SpeechBackend>,
        mut publish: impl FnMut(StreamUpdate) + Send + 'static,
    ) -> Option<Self> {
        let info = backend.runtime_info();
        if !supports_native(&info) {
            return None;
        }
        let mut stream = backend.open_stream(info.generation)?;
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let (reply, result) = mpsc::channel();
        let cancel = CancellationSource::default();
        stream.set_cancellation_token(cancel.token());
        let stop = cancel.clone();
        std::thread::Builder::new()
            .name("ow-native-preview".into())
            .spawn(move || {
                let mut previous = String::new();
                while let Ok(batch) = rx.recv() {
                    if stop.is_canceled() {
                        break;
                    }
                    let (samples, finish) = match batch {
                        Batch::Audio(pcm) => (pcm, false),
                        Batch::Finish(pcm) => (pcm, true),
                    };
                    let update = match stream.push(samples, finish) {
                        Ok(update) if !stop.is_canceled() => update,
                        Ok(_) | Err(EngineError::Canceled) => break,
                        Err(err) => {
                            tracing::warn!("Live speech preview stopped: {err}");
                            break;
                        }
                    };
                    let display = update.display();
                    if display != previous && !display.is_empty() {
                        previous = display;
                        publish(update.clone());
                    }
                    if finish {
                        if update.is_final {
                            let _ = reply.send(update);
                        }
                        break;
                    }
                }
            })
            .map_err(|err| tracing::warn!("Cannot start native preview: {err}"))
            .ok()?;
        Some(Self {
            tx,
            result,
            cancel,
            pending: Vec::with_capacity(UPDATE),
            dropped: false,
            backend,
            generation: info.generation,
        })
    }

    /// Retain silence and deliver every sample once. A gap invalidates the
    /// whole stream. The recording continues independently on the audio worker.
    pub fn feed(&mut self, mut samples: &[f32]) {
        while !samples.is_empty() && !self.cancel.is_canceled() {
            let count = (UPDATE - self.pending.len()).min(samples.len());
            self.pending.extend_from_slice(&samples[..count]);
            samples = &samples[count..];
            if self.pending.len() == UPDATE {
                let pcm = std::mem::replace(&mut self.pending, Vec::with_capacity(UPDATE));
                match self.tx.try_send(Batch::Audio(pcm)) {
                    Ok(()) => {}
                    Err(mpsc::TrySendError::Disconnected(_)) => self.cancel.cancel(),
                    Err(mpsc::TrySendError::Full(_)) => {
                        if !self.dropped {
                            tracing::warn!(
                                "Native preview missed audio, keeping the full recording for transcription"
                            );
                        }
                        self.dropped = true;
                    }
                }
            }
        }
    }

    /// Must be called after capture drains and outside the preview mutex.
    pub fn finish(self) -> Option<FinishedStream> {
        self.finish_cancelable(&crate::CancellationToken::none())
    }

    /// Stop waiting for a slow native decoder or remote host on user cancellation.
    pub fn finish_cancelable(
        mut self,
        cancel: &crate::CancellationToken,
    ) -> Option<FinishedStream> {
        if self.dropped || self.cancel.is_canceled() || cancel.is_canceled() {
            return None;
        }
        self.tx
            .try_send(Batch::Finish(std::mem::take(&mut self.pending)))
            .ok()?;
        let deadline = std::time::Instant::now() + FINISH_TIMEOUT;
        let update = loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() || cancel.is_canceled() {
                return None;
            }
            match self
                .result
                .recv_timeout(remaining.min(Duration::from_millis(50)))
            {
                Ok(update) => break update,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        };
        Some(FinishedStream {
            backend: Arc::clone(&self.backend),
            generation: self.generation,
            text: update.display(),
            heard_ms: update.received_ms,
        })
    }
}

impl Drop for NativePreview {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{LocalDecoder, ModelLoadConfig, ParakeetBackend, TranscribeOptions};
    use crate::{DevicePreference, Transcript};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Observations {
        resets: usize,
        blocks: Vec<(usize, bool, bool)>,
        samples: Vec<f32>,
    }

    struct Decoder {
        log: Arc<Mutex<Observations>>,
        open: bool,
        heard: usize,
    }

    impl LocalDecoder for Decoder {
        fn runtime_version(&self) -> String {
            "test".to_owned()
        }

        fn transcribe(&mut self, _: &[f32], _: Option<&str>) -> Result<Transcript, EngineError> {
            assert!(!self.open, "whole-clip decode overlapped the stream");
            Ok(Transcript {
                text: "offline".into(),
                ..Default::default()
            })
        }

        fn stream(
            &mut self,
            _id: u64,
            _peer_language: Option<&str>,
            pcm: &[f32],
            begin: bool,
            finish: bool,
        ) -> Result<StreamUpdate, EngineError> {
            assert_eq!(std::thread::current().name(), Some("ow-speech"));
            assert_ne!(self.open, begin);
            self.open = true;
            let mut log = self.log.lock().unwrap();
            log.blocks.push((pcm.len(), begin, finish));
            log.samples.extend_from_slice(pcm);
            self.heard += pcm.len();
            if pcm.first() == Some(&-1.0) {
                return Err(EngineError::Inference("test error".into()));
            }
            Ok(StreamUpdate {
                committed: if finish { "Good morning." } else { "Good" }.to_owned(),
                tentative: if finish { "" } else { " morning" }.to_owned(),
                received_ms: (self.heard / 16) as i64,
                is_final: finish,
                utterances: None,
            })
        }

        fn reset_stream(&mut self, _id: u64) {
            assert_eq!(std::thread::current().name(), Some("ow-speech"));
            self.log.lock().unwrap().resets += 1;
            self.open = false;
            self.heard = 0;
        }
    }

    fn config() -> ModelLoadConfig {
        ModelLoadConfig {
            engine: EngineKind::TranscribeCpp,
            model_key: "parakeet-unified-en".into(),
            requested_device: DevicePreference::Cpu,
            ..Default::default()
        }
    }

    fn model() -> (Arc<ParakeetBackend>, Arc<Mutex<Observations>>) {
        let log = Arc::new(Mutex::new(Observations::default()));
        let shared = Arc::clone(&log);
        let backend = Arc::new(ParakeetBackend::with_factory(
            Arc::new(move |_| {
                Ok(Box::new(Decoder {
                    log: Arc::clone(&shared),
                    open: false,
                    heard: 0,
                }))
            }),
            false,
        ));
        backend.load_model(config()).unwrap();
        (backend, log)
    }

    #[test]
    fn nemotron_keeps_final_utterances_and_revises_only_the_partial() {
        let mut words = NemoTranscript::default();
        words.apply("  Turn left ", false, 0.75);
        words.apply("Turn right.", true, 1.5);
        words.apply("At the fly", false, 2.25);
        let first = words.snapshot(false);
        assert_eq!(first.committed, "Turn right.");
        assert_eq!(first.display(), "Turn right. At the fly");
        assert!(!first.is_final);
        words.apply(" At the light. ", true, 3.0);
        words.apply("discard me", false, 3.75);
        words.apply("", true, 4.5);
        let last = words.snapshot(true);
        assert!(last.tentative.is_empty());
        assert_eq!(last.display(), "Turn right. At the light.");
        assert_eq!(last.received_ms, 4500);
        assert!(last.is_final);
    }

    #[test]
    fn nemotron_always_requires_the_final_offline_pass() {
        let (model, _) = model();
        let info = model
            .load_model(ModelLoadConfig {
                engine: EngineKind::Nemotron,
                model_key: "nemotron-3.5".into(),
                ..config()
            })
            .unwrap();
        let caps = model.capabilities();
        assert!(caps.native_streaming);
        assert!(caps.languages.iter().any(|l| l == "zh"));
        let backend: Arc<dyn SpeechBackend> = model;
        let finished = FinishedStream {
            backend: Arc::clone(&backend),
            generation: info.generation,
            text: "Stream result".into(),
            heard_ms: 31_000,
        };
        assert!(
            finished
                .into_transcript(&backend, &vec![32; 31 * RATE], 0)
                .is_none()
        );
    }

    #[test]
    fn canceled_finish_does_not_wait_for_a_blocked_stream() {
        let (backend, _) = model();
        let (started, waiting) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let mut preview = NativePreview::start(backend, move |_| {
            let _ = started.send(());
            let _ = blocked.recv_timeout(Duration::from_secs(4));
        })
        .unwrap();
        preview.feed(&vec![0.1; UPDATE]);
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        let cancel = CancellationSource::new();
        let start = std::time::Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(30));
                cancel.cancel();
            });
            assert!(preview.finish_cancelable(&cancel.token()).is_none());
            let _ = release.send(());
        });
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn delivers_silence_once_flushes_tail_and_suppresses_duplicate_revisions() {
        let (model, log) = model();
        let backend: Arc<dyn SpeechBackend> = model;
        let (tx, rx) = mpsc::channel();
        let mut preview =
            NativePreview::start(backend.clone(), move |u| tx.send(u.display()).unwrap()).unwrap();
        let mut audio = vec![0.; UPDATE * 2 + 913];
        audio[UPDATE + 4] = 0.8;
        for chunk in audio.chunks(315) {
            preview.feed(chunk);
        }
        let result = preview.finish().unwrap();
        assert_eq!(result.text, "Good morning.");
        assert_eq!(result.heard_ms, (audio.len() / 16) as i64);
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            ["Good morning", "Good morning."]
        );
        let log = log.lock().unwrap();
        assert_eq!(log.samples, audio);
        assert_eq!(
            log.blocks,
            [
                (UPDATE, true, false),
                (UPDATE, false, false),
                (913, false, true)
            ]
        );
        assert_eq!(log.resets, 1);
    }

    #[test]
    fn finished_stream_requires_same_backend_generation_full_duration_and_audio() {
        let (model, _) = model();
        let backend: Arc<dyn SpeechBackend> = model.clone();
        let other: Arc<dyn SpeechBackend> = self::model().0;
        let generation = backend.runtime_info().generation;
        let completed = |heard_ms: i64| FinishedStream {
            backend: backend.clone(),
            generation,
            text: "Finished.".to_owned(),
            heard_ms,
        };
        let audio = vec![32i16; 30 * RATE];
        assert!(
            completed(30_000)
                .into_transcript(&backend, &audio[..audio.len() - 1], 0)
                .is_none()
        );
        assert!(
            completed(30_000)
                .into_transcript(&other, &audio, 0)
                .is_none()
        );
        assert!(
            completed(29_899)
                .into_transcript(&backend, &audio, 0)
                .is_none()
        );
        assert!(
            completed(30_101)
                .into_transcript(&backend, &audio, 0)
                .is_none()
        );
        assert!(
            completed(30_000)
                .into_transcript(&backend, &audio, 1)
                .is_none()
        );
        assert!(
            completed(30_000)
                .into_transcript(&backend, &vec![0; 30 * RATE], 0)
                .is_none()
        );
        assert_eq!(
            completed(30_100)
                .into_transcript(&backend, &audio, 0)
                .as_deref(),
            Some("Finished.")
        );
        model.load_model(config()).unwrap();
        assert!(
            completed(30_000)
                .into_transcript(&backend, &audio, 0)
                .is_none()
        );
        model
            .load_model(ModelLoadConfig {
                model_key: "parakeet-110m-en".into(),
                ..config()
            })
            .unwrap();
        assert!(!model.capabilities().native_streaming);
        assert!(NativePreview::start(backend, |_| {}).is_none());
        assert!(model.capabilities().live_preview);
        model
            .load_model(ModelLoadConfig {
                model_key: "cohere-transcribe-2.0".into(),
                ..config()
            })
            .unwrap();
        assert!(!model.capabilities().live_preview);
        assert!(matches!(
            model.preview(&[0.1; 320], &Default::default(), None),
            Err(EngineError::Canceled)
        ));
    }

    #[test]
    fn durable_decode_reload_and_new_stream_interrupt_the_old_stream() {
        let (model, log) = model();
        let generation = model.runtime_info().generation;
        let mut first = model.open_stream(generation).unwrap();
        first.push(vec![0.5; 320], false).unwrap();
        assert!(!model.warmup().unwrap());
        let mut second = model.open_stream(generation).unwrap();
        second.push(vec![0.5; 160], false).unwrap();
        assert!(matches!(
            first.push(vec![], true),
            Err(EngineError::Canceled)
        ));
        drop(first);
        second.push(vec![0.5; 160], false).unwrap();
        assert_eq!(
            model
                .transcribe(&[0.5; 320], &TranscribeOptions::default(), None)
                .unwrap()
                .text,
            "offline"
        );
        assert!(second.push(vec![], true).is_err());
        let mut third = model.open_stream(generation).unwrap();
        third.push(vec![0.; 160], false).unwrap();
        model.load_model(config()).unwrap();
        assert!(third.push(vec![], true).is_err());
        assert!(model.open_stream(generation).is_none());
        assert_eq!(log.lock().unwrap().resets, 3);
    }

    #[test]
    fn queue_overflow_never_promotes_the_partial_transcript() {
        let (model, _) = model();
        let (blocked, wait) = mpsc::channel();
        let (unblock, resume) = mpsc::channel();
        let mut preview = NativePreview::start(model, move |_| {
            blocked.send(()).unwrap();
            resume.recv().unwrap();
        })
        .unwrap();
        preview.feed(&vec![0.5; UPDATE]);
        wait.recv_timeout(Duration::from_secs(3)).unwrap();
        preview.feed(&vec![0.5; (QUEUE + 1) * UPDATE]);
        assert!(preview.dropped);
        unblock.send(()).unwrap();
        assert!(preview.finish().is_none());
    }

    #[test]
    fn failed_feed_releases_model_and_cannot_finalize_a_partial_result() {
        let (model, log) = model();
        let mut preview =
            NativePreview::start(model.clone(), |_| panic!("failed preview emitted text")).unwrap();
        preview.feed(&vec![-1.; UPDATE]);
        assert!(preview.finish().is_none());
        assert_eq!(log.lock().unwrap().resets, 1);
        assert!(model.warmup().unwrap());
    }
}
