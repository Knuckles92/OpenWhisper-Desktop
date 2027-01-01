//! Own one native stream and its DSP worker at a time. A replacement can
//! capture into a fresh ring while the old ring drains to the same journal.
use super::*;
use crate::backend::ranked_replacements;

const FIRST_BLOCK: Duration = Duration::from_secs(3);
const STALLED: Duration = Duration::from_secs(1);
const OVERFLOW: &str =
    "Audio input kept overflowing because the computer could not keep up. Recording stopped.";

#[derive(Default)]
struct Health {
    last_block: Option<Instant>,
    error: Option<String>,
    overflows: VecDeque<Instant>,
}

impl Health {
    fn stalled(&self, opened: Instant, now: Instant) -> bool {
        match self.last_block {
            Some(last) => now.saturating_duration_since(last) > STALLED,
            None => now.saturating_duration_since(opened) > FIRST_BLOCK,
        }
    }

    fn overflow(&mut self, now: Instant) {
        self.overflows
            .retain(|time| now.duration_since(*time) <= Duration::from_secs(5));
        self.overflows.push_back(now);
        if self.overflows.len() >= 3 {
            self.error = Some(OVERFLOW.into());
        }
    }
}

pub(super) struct Watching {
    stopping: Arc<AtomicBool>,
    worker: JoinHandle<Input>,
}

impl Watching {
    pub(super) fn start(
        recorder: &AudioRecorder,
        shared: &Arc<PipelineShared>,
        journal: &Arc<Mutex<Option<RecordingJournal>>>,
    ) -> AudioResult<(Self, AudioDevice)> {
        let stopping = Arc::new(AtomicBool::new(false));
        let mut capture = Capture {
            backend: recorder.backend.clone(),
            config: recorder.config.clone(),
            shared: shared.clone(),
            journal: journal.clone(),
            callbacks: recorder.callbacks.clone(),
            stopping: stopping.clone(),
            failed: Vec::new(),
        };
        let mut input = capture.open(true)?;
        let device = input.device.clone();
        input.start_dsp(&capture)?;
        let worker = thread::Builder::new()
            .name("ow-audio-input".into())
            .spawn(move || capture.watch(input))
            .map_err(|e| AudioError::CaptureFailed(format!("failed to monitor capture: {e}")))?;
        Ok((Self { stopping, worker }, device))
    }

    pub(super) fn finish(self) -> AudioResult<Input> {
        self.stopping.store(true, Ordering::Release);
        self.worker.thread().unpark();
        self.worker
            .join()
            .map_err(|_| AudioError::CaptureFailed("Microphone monitor failed".into()))
    }
}

struct Capture {
    backend: Arc<dyn AudioBackend>,
    config: RecorderConfig,
    shared: Arc<PipelineShared>,
    journal: Arc<Mutex<Option<RecordingJournal>>>,
    callbacks: RecorderCallbacks,
    stopping: Arc<AtomicBool>,
    failed: Vec<DeviceKey>,
}

impl Capture {
    fn ended(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
            || self.shared.canceled.load(Ordering::Acquire)
            || self
                .shared
                .last_error
                .lock()
                .expect("last_error poisoned")
                .is_some()
    }

    fn open(&mut self, initial: bool) -> AudioResult<Input> {
        // Opening the system mic directly avoids enumerating every endpoint
        // on each press. Replacements must still exclude the failed device.
        let mut last_error = None;
        if initial
            && self.config.device_kind == DeviceKind::Input
            && self.config.device_priority.is_empty()
        {
            match self.open_device(None) {
                Ok(input) => return Ok(input),
                Err(err) => last_error = Some(err),
            }
        }
        let devices = match self.config.device_kind {
            DeviceKind::Input => self.backend.list_input_devices()?,
            DeviceKind::Loopback => self.backend.list_loopback_devices()?,
        };
        let candidates = if initial {
            ranked_candidates(&self.config.device_priority, &devices, &[])
        } else {
            ranked_replacements(&self.config.device_priority, &devices, &self.failed)
        };
        if initial && candidates.is_empty() && last_error.is_none() {
            return self.open_device(None);
        }
        for device in candidates {
            if self.ended() {
                break;
            }
            match self.open_device(Some(device.id.clone())) {
                Ok(input) => return Ok(input),
                Err(err) => {
                    self.failed.push(device.key());
                    tracing::warn!("Failed to open audio capture candidate: {err}");
                    last_error = Some(err);
                }
            }
        }
        Err(last_error
            .unwrap_or_else(|| AudioError::DeviceNotFound("No audio device available".into())))
    }

    fn open_device(&self, device_id: Option<String>) -> AudioResult<Input> {
        let ring = Arc::new(AudioRingBuffer::new(self.config.ring_buffer_capacity));
        let health = Arc::new(Mutex::new(Health::default()));
        let frames = health.clone();
        let errors = health.clone();
        let output = ring.clone();
        let shared = Arc::downgrade(&self.shared);
        let stream = self.backend.open_capture(
            &StreamConfig {
                device_id,
                kind: self.config.device_kind,
                preferred_sample_rate: self.config.preferred_capture_rate,
                preferred_channels: self.config.preferred_capture_channels,
            },
            Box::new(move |block| {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                if block.is_empty() || shared.canceled.load(Ordering::Relaxed) {
                    return;
                }
                let mut health = frames.lock().expect("input health poisoned");
                if health.error.is_some() {
                    return;
                }
                let now = Instant::now();
                health.last_block = Some(now);
                if !shared.paused.load(Ordering::Relaxed) && output.push_slice(block) > 0 {
                    health.overflow(now);
                    shared.input_overflows.fetch_add(1, Ordering::Relaxed);
                }
            }),
            Box::new(move |msg| {
                errors
                    .lock()
                    .expect("input health poisoned")
                    .error
                    .get_or_insert(msg);
            }),
        )?;
        Ok(Input {
            device: stream.format().device.clone(),
            channels: u64::from(stream.format().channels.max(1)),
            stream: Some(stream),
            opened: Instant::now(),
            health,
            ring,
            worker: None,
            prior_drops: (0, 0),
            switches: 0,
        })
    }

    fn watch(mut self, mut input: Input) -> Input {
        while !self.ended() {
            thread::park_timeout(Duration::from_millis(20));
            if self.ended() {
                break;
            }
            let Some(reason) = input.lost() else { continue };
            // Invalidate callbacks from the old device immediately. Do not
            // make opening the replacement wait for the driver's close().
            input.ring.close();
            self.failed.push(input.device.key());
            let replacement = if self.config.device_kind == DeviceKind::Input && reason != OVERFLOW
            {
                self.open(false).ok()
            } else {
                None
            };
            input.retire();
            if self.ended() {
                break;
            }
            let Some(mut next) = replacement else {
                self.shared
                    .set_error(reason, self.callbacks.on_error.as_ref());
                break;
            };
            next.prior_drops = input.drops();
            next.switches = input.switches + 1;
            *self.shared.post_roll.lock().expect("post_roll poisoned") =
                PostRollGate::new(self.config.target_sample_rate, self.config.post_roll);
            let gap = vec![0.0; self.config.target_sample_rate as usize / 4];
            append_pcm(&self.shared, &self.journal, &self.callbacks, &gap);
            if let Err(err) = next.start_dsp(&self) {
                self.shared
                    .set_error(err.to_string(), self.callbacks.on_error.as_ref());
                break;
            }
            if let Some(notify) = &self.callbacks.on_device_switch {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    notify(input.device.short_name(), next.device.short_name());
                }));
            }
            input = next;
        }
        input
    }
}

pub(super) struct Input {
    pub(super) device: AudioDevice,
    pub(super) switches: u64,
    channels: u64,
    opened: Instant,
    health: Arc<Mutex<Health>>,
    stream: Option<Box<dyn CaptureStream>>,
    ring: Arc<AudioRingBuffer>,
    worker: Option<JoinHandle<()>>,
    prior_drops: (u64, u64),
}

impl Input {
    fn start_dsp(&mut self, capture: &Capture) -> AudioResult<()> {
        let format = self.stream.as_ref().expect("open device").format().clone();
        let ring = self.ring.clone();
        let shared = capture.shared.clone();
        let journal = capture.journal.clone();
        let callbacks = capture.callbacks.clone();
        let config = capture.config.clone();
        self.worker = Some(
            thread::Builder::new()
                .name("ow-audio-dsp".into())
                .spawn(move || {
                    dsp_worker_loop(
                        ring,
                        shared,
                        journal,
                        callbacks,
                        format.sample_rate,
                        format.channels,
                        config.target_sample_rate,
                        config.remove_dc_offset,
                        config.level_smoothing,
                        config.vad,
                    );
                })
                .map_err(|e| {
                    AudioError::CaptureFailed(format!("failed to spawn DSP worker thread: {e}"))
                })?,
        );
        Ok(())
    }

    fn lost(&self) -> Option<String> {
        let stream = self.stream.as_ref()?;
        let health = self.health.lock().expect("input health poisoned");
        health.error.clone().or_else(|| {
            (stream.requires_audio_blocks()
                && (!stream.is_active() || health.stalled(self.opened, Instant::now())))
            .then(|| "The microphone stopped sending audio and no backup is available.".to_owned())
        })
    }

    pub(super) fn is_active(&self) -> bool {
        self.stream
            .as_ref()
            .is_some_and(|stream| stream.is_active())
    }

    pub(super) fn drops(&self) -> (u64, u64) {
        let dropped = self.ring.dropped_samples();
        (
            self.prior_drops.0 + dropped,
            self.prior_drops.1 + dropped / self.channels,
        )
    }

    fn retire(&mut self) {
        if let Some(mut stream) = self.stream.take() {
            let _ = thread::Builder::new()
                .name("ow-audio-retire".into())
                .spawn(move || stream.stop());
        }
        self.stop();
    }

    pub(super) fn stop(&mut self) -> Option<String> {
        // A failed stream retired while Stop was pressed must not invalidate
        // the audio captured before the switch. Ignore its stale callbacks.
        let error = self.stream.take().and_then(|mut stream| {
            stream.stop();
            self.health
                .lock()
                .expect("input health poisoned")
                .error
                .clone()
        });
        self.ring.close();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        error
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::FakeAudioBackend;
    use std::sync::mpsc;

    #[test]
    fn loss_limits_measure_callbacks_and_keep_a_single_overflow() {
        let start = Instant::now();
        let mut health = Health::default();
        assert!(!health.stalled(start, start + FIRST_BLOCK));
        assert!(health.stalled(start, start + FIRST_BLOCK + Duration::from_millis(1)));
        health.last_block = Some(start);
        assert!(!health.stalled(start, start + STALLED));
        assert!(health.stalled(start, start + STALLED + Duration::from_millis(1)));
        for seconds in [0, 3, 6] {
            health.overflow(start + Duration::from_secs(seconds));
            assert!(health.error.is_none());
        }
        health.overflow(start + Duration::from_secs(8));
        assert_eq!(health.error.as_deref(), Some(OVERFLOW));
    }

    #[test]
    fn stall_goes_to_ranked_backup_then_default_with_one_journal_and_gap_per_switch() {
        let tmp = tempfile::tempdir().unwrap();
        let output = tmp.path().join("take.wav");
        let (backend, injector) = FakeAudioBackend::manual(16_000, 1);
        let mut default = backend.list_input_devices().unwrap().remove(0);
        default.name = "Laptop".into();
        let mic = |name: &str| AudioDevice {
            id: name.into(),
            name: name.into(),
            is_default: false,
            ..default.clone()
        };
        let mut config = RecorderConfig::new(&output);
        config.device_priority = ["USB", "Missing", "Desk"]
            .iter()
            .map(|name| mic(name).key())
            .collect();
        config.post_roll.max_ms = 0;
        config.end_padding_ms = 0;
        config.remove_dc_offset = false;
        backend.set_input_devices(vec![mic("USB"), mic("Missing"), mic("Desk"), default]);
        backend.set_open_failure("Missing", "unavailable");
        let (tx, rx) = mpsc::channel();
        let mut recorder = AudioRecorder::new(backend, config).with_callbacks(RecorderCallbacks {
            on_device_switch: Some(Arc::new(move |from, to| tx.send((from, to)).unwrap())),
            ..Default::default()
        });
        assert_eq!(recorder.start().unwrap().name, "USB");
        let journal = recorder.journal_id().unwrap();
        assert!(injector.push_frames(vec![0.25; 1600]));
        // No further callbacks. A stalled device can still report itself active.
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            ("USB".into(), "Desk".into())
        );
        assert!(injector.push_frames(vec![-0.5; 1600]));
        assert!(injector.trigger_error("Desk unplugged"));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            ("Desk".into(), "Laptop".into())
        );
        assert_eq!(recorder.journal_id().as_ref(), Some(&journal));
        assert!(injector.push_frames(vec![0.75; 1600]));
        let deadline = Instant::now() + Duration::from_secs(2);
        while recorder.elapsed_seconds() < 0.79 {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        let saved = recorder.stop_and_finalize(Some(&output)).unwrap();
        assert_eq!(saved.device_name, "Laptop");
        assert_eq!(saved.device_switches, 2);
        assert_eq!(saved.dropped_frames, 0);
        assert_eq!(saved.journal_id, Some(journal));
        let mut expected = vec![0.25; 1600];
        expected.extend([0.0; 4000]);
        expected.extend([-0.5; 1600]);
        expected.extend([0.0; 4000]);
        expected.extend([0.75; 1600]);
        assert_eq!(saved.samples_16k, pcm_f32_to_i16(&expected));
        assert_eq!(
            crate::wav::read_wav_i16(&output).unwrap().samples,
            saved.samples_16k
        );
        recorder.acknowledge_recording().unwrap();
    }

    #[test]
    fn exhausted_ranking_never_opens_an_unlisted_microphone_or_loops_the_default() {
        let tmp = tempfile::tempdir().unwrap();
        let (backend, injector) = FakeAudioBackend::manual(16_000, 1);
        let default = backend.list_input_devices().unwrap().remove(0);
        backend.set_input_devices(vec![
            default.clone(),
            AudioDevice {
                id: "other".into(),
                name: "Conference room".into(),
                is_default: false,
                ..default
            },
        ]);
        let (tx, rx) = mpsc::channel();
        let mut recorder =
            AudioRecorder::new(backend, RecorderConfig::new(tmp.path().join("take.wav")))
                .with_callbacks(RecorderCallbacks {
                    on_error: Some(Arc::new(move |error| tx.send(error).unwrap())),
                    ..Default::default()
                });
        recorder.start().unwrap();
        assert!(injector.trigger_error("Disconnected"));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            "Disconnected"
        );
        assert!(recorder.stop_and_finalize(None).is_err());
        assert!(rx.try_recv().is_err());
        recorder.discard_journal().unwrap();
    }
}
