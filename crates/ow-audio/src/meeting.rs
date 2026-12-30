//! Long-lived meeting inputs. Keep device enumeration, open and shutdown off
//! the audio callbacks. Each source can be replaced without stopping its peer.
pub mod setup;

use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::backend::ranked_candidates;
use crate::{
    AudioBackend, AudioDevice, CaptureStream, DeviceKey, DeviceKind, SincResampler, StreamConfig,
    TARGET_SAMPLE_RATE_HZ,
};

const POLL: Duration = Duration::from_secs(1);
const RETRY: Duration = Duration::from_secs(3);
const FIRST_BLOCK: Duration = Duration::from_secs(4);
const STALL: Duration = Duration::from_secs(3);
const MAX_MICS: usize = 4;

#[derive(Debug, Default, Clone)]
pub struct ChannelHealth {
    pub device: String,
    pub active: bool,
    pub receiving: bool,
    pub stalled: bool,
    pub rms: f32,
    pub generation: u64,
    pub signal_windows: u64,
}

#[derive(Default)]
struct Monitor {
    health: ChannelHealth,
    signal_threshold: Option<f32>,
    // Reset just this input's resampling filter across a privacy transition.
    revision: u64,
    opened: Option<Instant>,
    last: Option<Instant>,
    last_pulse: Option<Instant>,
    samples: usize,
    squares: f64,
    loud: u32,
}

impl Monitor {
    fn open(&mut self, device: String, now: Instant) {
        let health = ChannelHealth {
            active: true,
            device,
            generation: self.health.generation + 1,
            signal_windows: self.health.signal_windows,
            stalled: self.health.stalled,
            ..Default::default()
        };
        *self = Self {
            health,
            opened: Some(now),
            revision: self.revision,
            signal_threshold: self.signal_threshold,
            ..Default::default()
        };
    }

    fn late(&self, now: Instant) -> bool {
        match self.last {
            Some(t) => now.saturating_duration_since(t) >= STALL,
            None => self
                .opened
                .is_some_and(|t| now.saturating_duration_since(t) >= FIRST_BLOCK),
        }
    }

    fn clear_level(&mut self) {
        self.samples = 0;
        self.squares = 0.;
        self.loud = 0;
        self.health.rms = 0.;
    }

    fn observe(&mut self, now: Instant, samples: usize, squares: f64) {
        self.last = Some(now);
        self.health.stalled = false;
        if samples == 0 {
            self.clear_level();
            return;
        }
        self.samples += samples;
        self.squares += squares;
        if self.samples >= TARGET_SAMPLE_RATE_HZ as usize / 4 {
            self.health.rms = (self.squares / self.samples as f64).sqrt() as f32;
            self.squares = 0.;
            self.samples = 0;
            if self.health.rms * 32768. >= self.signal_threshold.unwrap_or(300.) {
                self.loud += 1;
                if self.loud >= 2
                    && self.last_pulse.is_none_or(|last| {
                        now.saturating_duration_since(last) >= Duration::from_secs(2)
                    })
                {
                    self.health.signal_windows += 1;
                    self.last_pulse = Some(now);
                }
            } else {
                self.loud = 0;
            }
        }
    }

    fn snapshot(&self, now: Instant) -> ChannelHealth {
        let mut h = self.health.clone();
        h.receiving = h.active && self.last.is_some() && !self.late(now);
        if !h.receiving {
            h.rms = 0.;
        }
        h
    }
}

struct Session {
    start: Instant,
    accept_after: Instant,
    paused_at: Option<Instant>,
    private: bool,
    stopped: bool,
    mic: Monitor,
    system: Monitor,
}

impl Session {
    fn new(now: Instant) -> Self {
        Self {
            start: now,
            accept_after: now,
            paused_at: None,
            private: false,
            stopped: false,
            mic: Monitor::default(),
            system: Monitor::default(),
        }
    }

    fn channel(&mut self, kind: DeviceKind) -> &mut Monitor {
        match kind {
            DeviceKind::Input => &mut self.mic,
            DeviceKind::Loopback => &mut self.system,
        }
    }

    fn pause(&mut self, value: bool, now: Instant) {
        if value == self.paused_at.is_some() {
            return;
        }
        self.mic.revision += 1;
        self.system.revision += 1;
        if value {
            self.paused_at = Some(now);
            self.mic.clear_level();
            self.system.clear_level();
        } else if let Some(start) = self.paused_at.take() {
            self.start += now.saturating_duration_since(start);
            self.accept_after = now;
        }
    }
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

type Sink = dyn Fn(DeviceKind, Vec<f32>, Duration) + Send + Sync;

struct Output {
    include_app_audio: bool,
    session: Mutex<Session>,
    mix: fn(&[f32], usize) -> Vec<f32>,
    send: Box<Sink>,
}

// The backend can call back before returning its negotiated rate and channel
// count. Retain those first blocks until the stream has actually opened.
#[derive(Default)]
struct Input {
    pending: Vec<(Instant, u64, Vec<f32>)>,
    channels: usize,
    resampler: Option<SincResampler>,
    revision: u64,
    generation: u64,
    failed: bool,
}

impl Input {
    fn feed(&mut self, output: &Output, kind: DeviceKind, now: Instant, data: &[f32]) {
        if data.is_empty() || self.failed {
            return;
        }
        let (revision, private, elapsed) = {
            let mut state = lock(&output.session);
            // Native queues may deliver a packet recorded during pause after
            // resume. Use the first sample's time, even on an opening stream.
            if state.stopped || now < state.accept_after {
                return;
            }
            if self.channels == 0 {
                if self.pending.len() < 32 && state.paused_at.is_none() {
                    self.pending
                        .push((now, state.channel(kind).revision, data.to_vec()));
                }
                return;
            }
            if state.channel(kind).health.generation != self.generation {
                return;
            }
            if state.paused_at.is_some() {
                state.channel(kind).observe(now, 0, 0.);
                return;
            }
            (
                state.channel(kind).revision,
                kind == DeviceKind::Input && state.private,
                now.saturating_duration_since(state.start),
            )
        };
        let mut mono = if private {
            vec![0.; data.len() / self.channels]
        } else {
            (output.mix)(data, self.channels)
        };
        if let Some(converter) = &mut self.resampler {
            if self.revision != revision {
                converter.reset();
            }
            mono = converter.push_f32(&mono);
        }
        self.revision = revision;
        let squares = mono.iter().map(|s| f64::from(*s).powi(2)).sum();
        let mut state = lock(&output.session);
        if state.stopped || state.channel(kind).revision != revision {
            return;
        }
        let monitor = state.channel(kind);
        if !monitor.health.active || monitor.health.generation != self.generation {
            return;
        }
        monitor.observe(now, mono.len(), squares);
        if !mono.is_empty() {
            (output.send)(kind, mono, elapsed);
        }
    }
}

struct Source {
    kind: DeviceKind,
    priority: Vec<DeviceKey>,
    excluded: Vec<DeviceKey>,
    stream: Option<Box<dyn CaptureStream>>,
    last_attempt: Option<Instant>,
}

impl Source {
    fn new(kind: DeviceKind, priority: Vec<DeviceKey>) -> Self {
        Self {
            kind,
            priority,
            excluded: Vec::new(),
            stream: None,
            last_attempt: None,
        }
    }

    fn candidates(&mut self, devices: &[AudioDevice]) -> Vec<AudioDevice> {
        if self.kind == DeviceKind::Loopback {
            // macOS lists the process tap, granted ScreenCaptureKit output,
            // and configured virtual input drivers in fallback order.
            if devices
                .first()
                .is_some_and(|d| crate::backend::macos_native_mix(&d.id))
            {
                return ranked_candidates(&[], devices, &[]);
            }
            return devices
                .iter()
                .find(|d| d.is_default)
                .or_else(|| devices.first())
                .cloned()
                .into_iter()
                .collect();
        }
        if !devices.is_empty() && devices.iter().all(|d| self.excluded.contains(&d.key())) {
            self.excluded.clear();
        }
        let mut ranked = ranked_candidates(&self.priority, devices, &self.excluded);
        for device in devices {
            if ranked.len() >= MAX_MICS {
                break;
            }
            if !self.excluded.contains(&device.key()) && !ranked.iter().any(|d| d.id == device.id) {
                ranked.push(device.clone());
            }
        }
        ranked.truncate(MAX_MICS);
        ranked
    }

    fn check(&mut self, backend: &dyn AudioBackend, output: &Arc<Output>, now: Instant) {
        let kind = self.kind;
        let lost = {
            let mut state = lock(&output.session);
            if state.stopped {
                return;
            }
            let monitor = state.channel(kind);
            if let Some(stream) = &self.stream {
                if stream.requires_audio_blocks() && monitor.late(now) {
                    monitor.health.stalled = true;
                    monitor.health.active = false;
                }
                if !stream.is_active() {
                    monitor.health.active = false;
                }
            }
            !monitor.health.active
        };
        if self
            .last_attempt
            .is_some_and(|last| now.saturating_duration_since(last) < RETRY)
        {
            return;
        }
        if !lost {
            if !self.priority.is_empty() {
                return;
            }
            let Some(current) = self.stream.as_ref() else {
                return;
            };
            let Some(default) = backend.default_device_key(kind) else {
                return;
            };
            if current.format().device.key() == default || self.excluded.contains(&default) {
                return;
            }
        }
        let devices = match kind {
            DeviceKind::Input => backend.list_input_devices(),
            DeviceKind::Loopback => backend.list_loopback_devices(),
        };
        if lock(&output.session).stopped {
            return;
        }
        self.last_attempt = Some(now);
        let Ok(devices) = devices else {
            return;
        };
        if let Some(mut stream) = self.stream.take() {
            if lost && kind == DeviceKind::Input {
                self.excluded.push(stream.format().device.key());
            }
            lock(&output.session).channel(kind).health.active = false;
            stream.stop();
        }
        for device in self.candidates(&devices) {
            let mut cfg = StreamConfig {
                device_id: Some(device.id.clone()),
                kind,
                preferred_sample_rate: Some(TARGET_SAMPLE_RATE_HZ),
                preferred_channels: Some(if kind == DeviceKind::Input {
                    1
                } else {
                    device.channels.max(1)
                }),
            };
            self.stream = Self::open(backend, output, &cfg);
            if self.stream.is_none() && kind == DeviceKind::Loopback && device.channels > 2 {
                cfg.preferred_channels = Some(2);
                self.stream = Self::open(backend, output, &cfg);
            }
            if self.stream.is_some() {
                return;
            }
            if kind == DeviceKind::Input {
                self.excluded.push(device.key());
            }
        }
    }

    fn open(
        backend: &dyn AudioBackend,
        output: &Arc<Output>,
        cfg: &StreamConfig,
    ) -> Option<Box<dyn CaptureStream>> {
        if lock(&output.session).stopped {
            return None;
        }
        let kind = cfg.kind;
        let input = Arc::new(Mutex::new(Input::default()));
        let reader = input.clone();
        let sink = output.clone();
        let errors = input.clone();
        let notify = output.clone();
        let mut stream = backend
            .open_meeting_capture(
                cfg,
                output.include_app_audio,
                Box::new(move |timestamp, data| {
                    lock(&reader).feed(&sink, kind, timestamp, data);
                }),
                Box::new(move |_| {
                    let mut reader = lock(&errors);
                    reader.failed = true;
                    let mut state = lock(&notify.session);
                    let monitor = state.channel(kind);
                    if reader.generation == monitor.health.generation {
                        monitor.health.active = false;
                    }
                }),
            )
            .ok()?;
        let format = stream.format();
        let mut reader = lock(&input);
        if reader.failed || lock(&output.session).stopped {
            drop(reader);
            stream.stop();
            return None;
        }
        reader.channels = usize::from(format.channels.max(1));
        if format.sample_rate != TARGET_SAMPLE_RATE_HZ {
            reader.resampler =
                Some(SincResampler::new(format.sample_rate, TARGET_SAMPLE_RATE_HZ).ok()?);
        }
        let revision = {
            let mut state = lock(&output.session);
            let monitor = state.channel(kind);
            monitor.open(format.device.display_name(), Instant::now());
            reader.generation = monitor.health.generation;
            monitor.revision
        };
        for (at, rev, data) in std::mem::take(&mut reader.pending) {
            if rev == revision {
                reader.feed(output, kind, at, &data);
            }
        }
        Some(stream)
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        if let Some(mut stream) = self.stream.take() {
            stream.stop();
        }
    }
}

/// A successful preflight can require a real stream before recording starts.
/// Optional preserves the normal best-effort loopback and watchdog behavior.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum SystemAudioPolicy {
    Disabled,
    Optional,
    Required,
}

impl SystemAudioPolicy {
    pub fn optional(enabled: bool) -> Self {
        if enabled {
            Self::Optional
        } else {
            Self::Disabled
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CaptureStartError {
    #[error("System audio became unavailable while starting.")]
    SystemAudioUnavailable,
    #[error("{0}")]
    Capture(String),
}

/// One meeting's microphone and optional output monitor. Dropping the handle
/// stops both devices and joins the watchdog before another meeting can start.
pub struct MeetingCapture {
    output: Arc<Output>,
    stop: mpsc::Sender<()>,
    worker: Option<JoinHandle<()>>,
    pub system_enabled: bool,
}

impl MeetingCapture {
    pub fn start(
        backend: Arc<dyn AudioBackend>,
        priority: Vec<DeviceKey>,
        system_enabled: bool,
        mix: fn(&[f32], usize) -> Vec<f32>,
        send: impl Fn(DeviceKind, Vec<f32>, Duration) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Self::start_with_policy(
            backend,
            priority,
            SystemAudioPolicy::optional(system_enabled),
            mix,
            send,
        )
        .map_err(|err| err.to_string())
    }

    pub fn start_with_policy(
        backend: Arc<dyn AudioBackend>,
        priority: Vec<DeviceKey>,
        policy: SystemAudioPolicy,
        mix: fn(&[f32], usize) -> Vec<f32>,
        send: impl Fn(DeviceKind, Vec<f32>, Duration) + Send + Sync + 'static,
    ) -> Result<Self, CaptureStartError> {
        let system_enabled = policy != SystemAudioPolicy::Disabled;
        let output = Arc::new(Output {
            include_app_audio: false,
            session: Mutex::new(Session::new(Instant::now())),
            mix,
            send: Box::new(send),
        });
        let mut sources = vec![Source::new(DeviceKind::Input, priority)];
        if system_enabled {
            sources.push(Source::new(DeviceKind::Loopback, Vec::new()));
        }
        if policy == SystemAudioPolicy::Required {
            // A permission request can block the first open. Do not open the
            // microphone at all until an output monitor has actually opened.
            sources.reverse();
        }
        for source in &mut sources {
            source.check(backend.as_ref(), &output, Instant::now());
            if policy == SystemAudioPolicy::Required
                && source.kind == DeviceKind::Loopback
                && !source.stream.as_ref().is_some_and(|s| s.is_active())
            {
                return Err(CaptureStartError::SystemAudioUnavailable);
            }
        }
        if policy == SystemAudioPolicy::Required && !lock(&output.session).system.health.active {
            return Err(CaptureStartError::SystemAudioUnavailable);
        }
        if sources.iter().all(|s| s.stream.is_none()) {
            return Err(CaptureStartError::Capture(
                "No audio devices could be opened.".into(),
            ));
        }
        let (stop, rx) = mpsc::channel();
        let monitor = output.clone();
        let worker = thread::Builder::new()
            .name("meeting-capture-watchdog".into())
            .spawn(move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) = rx.recv_timeout(POLL) {
                    for source in &mut sources {
                        source.check(backend.as_ref(), &monitor, Instant::now());
                    }
                }
            })
            .map_err(|e| CaptureStartError::Capture(e.to_string()))?;
        Ok(Self {
            output,
            stop,
            worker: Some(worker),
            system_enabled,
        })
    }

    pub fn pause(&self, paused: bool) {
        lock(&self.output.session).pause(paused, Instant::now());
    }

    pub fn set_mic_private(&self, private: bool) {
        let mut state = lock(&self.output.session);
        if state.private != private {
            state.private = private;
            state.mic.clear_level();
            state.mic.revision += 1;
        }
    }

    pub fn health(&self) -> (ChannelHealth, ChannelHealth) {
        let state = lock(&self.output.session);
        let now = Instant::now();
        (state.mic.snapshot(now), state.system.snapshot(now))
    }
}

impl Drop for MeetingCapture {
    fn drop(&mut self) {
        lock(&self.output.session).stopped = true;
        let _ = self.stop.send(());
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FakeAudioBackend;

    fn output() -> Arc<Output> {
        Arc::new(Output {
            include_app_audio: false,
            session: Mutex::new(Session::new(Instant::now())),
            mix: |data, _| data.to_vec(),
            send: Box::new(|_, _, _| {}),
        })
    }

    #[test]
    fn quiet_blocks_are_healthy_and_sustained_signal_is_rate_limited() {
        let mut m = Monitor::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        m.open("Mic".into(), start);
        assert!(!m.late(at(3999)));
        assert!(m.late(at(4000)));
        m.observe(at(4000), 4000, 0.);
        assert!(m.snapshot(at(6999)).receiving);
        assert!(m.late(at(7000)));
        for i in 1..=10 {
            m.observe(at(4000 + i * 250), 4000, 4000. * (300_f64 / 32768.).powi(2));
            assert_eq!(
                m.health.signal_windows,
                u64::from(i >= 2) + u64::from(i == 10)
            );
        }
        m.open("USB".into(), at(7100));
        assert_eq!(m.health.generation, 2);
        assert_eq!(m.health.signal_windows, 2);
        assert!(!m.snapshot(at(7100)).receiving);
        m.observe(at(7350), 4000, 4000.);
        m.observe(at(7500), 0, 0.);
        m.observe(at(7750), 4000, 4000.);
        assert_eq!(m.health.signal_windows, 2);
    }

    #[test]
    fn default_switches_only_when_unpinned_and_stall_excludes_failed_microphone() {
        for pinned in [true, false] {
            let (backend, _inject) = FakeAudioBackend::manual(16000, 1);
            let d = backend.list_input_devices().unwrap().remove(0);
            let mut usb = d.clone();
            usb.name = "Headset".into();
            usb.id = "usb".into();
            usb.is_default = false;
            backend.set_input_devices(vec![d.clone(), usb.clone()]);
            let out = output();
            let mut source = Source::new(
                DeviceKind::Input,
                if pinned { vec![d.key()] } else { vec![] },
            );
            let start = Instant::now();
            source.check(&*backend, &out, start);
            let name =
                |source: &Source| source.stream.as_ref().unwrap().format().device.name.clone();
            assert_eq!(name(&source), d.name);
            let mut old = d.clone();
            old.is_default = false;
            usb.is_default = true;
            backend.set_input_devices(vec![old, usb.clone()]);
            source.check(&*backend, &out, start + Duration::from_secs(2));
            assert_eq!(name(&source), d.name);
            source.check(&*backend, &out, start + Duration::from_secs(3));
            assert_eq!(
                name(&source),
                if pinned {
                    d.name.clone()
                } else {
                    usb.name.clone()
                }
            );
            let later = Instant::now() + Duration::from_secs(7);
            source.check(&*backend, &out, later);
            assert_eq!(
                name(&source),
                if pinned {
                    usb.name.clone()
                } else {
                    d.name.clone()
                }
            );
            let mut state = lock(&out.session);
            assert!(state.mic.health.stalled);
            state.mic.observe(later, 4000, 0.);
            assert!(!state.mic.health.stalled);
            drop(state);
            source.check(&*backend, &out, later + Duration::from_secs(1));
            assert_eq!(source.excluded.len(), 1);
        }
    }

    #[test]
    fn inactive_output_retries_and_tracks_new_default_but_silence_does_not_restart_it() {
        let (backend, _inject) = FakeAudioBackend::manual(16000, 1);
        let mut speaker = backend.list_input_devices().unwrap().remove(0);
        speaker.kind = DeviceKind::Loopback;
        let out = output();
        let mut source = Source::new(DeviceKind::Loopback, vec![]);
        let start = Instant::now();
        source.check(&*backend, &out, start);
        assert!(source.stream.is_none());
        backend.set_loopback_devices(vec![speaker.clone()]);
        source.check(&*backend, &out, start + RETRY);
        source.check(&*backend, &out, start + Duration::from_secs(15));
        assert_eq!(lock(&out.session).system.health.generation, 1);
        speaker.name = "New speakers".into();
        backend.set_loopback_devices(vec![speaker.clone()]);
        source.check(&*backend, &out, start + Duration::from_secs(16));
        assert_eq!(lock(&out.session).system.health.device, "New speakers");
        source.stream.as_mut().unwrap().stop();
        source.check(&*backend, &out, start + Duration::from_secs(20));
        assert_eq!(lock(&out.session).system.health.generation, 3);
    }

    #[test]
    fn macos_meeting_source_falls_back_in_order_when_native_open_is_refused() {
        use crate::{CORE_AUDIO_TAP_DEVICE_ID, SCREENCAPTUREKIT_DEVICE_ID};
        let (backend, _inject) = FakeAudioBackend::manual(16_000, 1);
        let template = backend.list_input_devices().unwrap().remove(0);
        let ids = [
            CORE_AUDIO_TAP_DEVICE_ID,
            SCREENCAPTUREKIT_DEVICE_ID,
            "BlackHole",
        ];
        backend.set_loopback_devices(
            ids.iter()
                .enumerate()
                .map(|(index, id)| AudioDevice {
                    kind: DeviceKind::Loopback,
                    id: (*id).into(),
                    name: (*id).into(),
                    is_default: index == 0,
                    ..template.clone()
                })
                .collect(),
        );
        for expected in ids {
            let mut source = Source::new(DeviceKind::Loopback, vec![]);
            source.check(&*backend, &output(), Instant::now());
            assert_eq!(source.stream.as_ref().unwrap().format().device.id, expected);
            backend.set_open_failure(expected, "permission denied");
        }
    }

    #[test]
    fn paused_time_and_old_callbacks_are_excluded_and_private_dictation_is_silent() {
        let start = Instant::now();
        let (tx, rx) = mpsc::channel();
        let out = Output {
            include_app_audio: false,
            session: Mutex::new(Session::new(start)),
            mix: |data, _| data.to_vec(),
            send: Box::new(move |_, data, elapsed| tx.send((data, elapsed)).unwrap()),
        };
        let at = |s| start + Duration::from_secs(s);
        let mut input = Input {
            generation: 1,
            channels: 1,
            ..Default::default()
        };
        let mut send = |t| input.feed(&out, DeviceKind::Input, at(t), &[0.25; 32]);
        lock(&out.session).mic.open("Mic".into(), start);
        send(1);
        lock(&out.session).pause(true, at(2));
        send(9);
        assert!(!lock(&out.session).mic.late(at(10)));
        lock(&out.session).pause(false, at(12));
        send(11); // late delivery of a packet recorded while paused
        lock(&out.session).private = true;
        send(13);
        lock(&out.session).mic.open("Replacement".into(), at(14));
        send(15);
        assert_eq!(
            rx.try_recv().unwrap(),
            (vec![0.25; 32], Duration::from_secs(1))
        );
        assert_eq!(
            rx.try_recv().unwrap(),
            (vec![0.; 32], Duration::from_secs(3))
        );
        assert!(rx.try_recv().is_err());
    }
}
