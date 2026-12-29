//! Temporary Meeting Mode input checks. Only level snapshots leave this module.
//! The outputs of the capture callbacks never reach ASR or a recording file.
use super::{Output, Session, Source, lock};
use crate::player::PlaybackSamples;
use crate::{AudioBackend, AudioPlaybackBackend, DeviceKey, DeviceKind, PlaybackHandle};
use serde::{Deserialize, Serialize};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

const CHANNEL_TIMEOUT: Duration = Duration::from_secs(6);
const POLL: Duration = Duration::from_millis(100);
const TONE_RATE: u32 = 48_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum Signal {
    Detected,
    Quiet,
    NoBlocks,
    OpenFailed,
    ToneFailed,
    Disabled,
    Unchecked,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct CheckResult {
    pub microphone: Signal,
    pub microphone_name: String,
    pub system_audio: Signal,
}

impl CheckResult {
    pub fn ready(&self) -> bool {
        self.microphone == Signal::Detected
            && matches!(self.system_audio, Signal::Detected | Signal::Disabled)
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckProgress {
    pub system: bool,
    pub remaining_ms: u64,
    pub level: f32,
}

fn test_tone() -> Vec<f32> {
    // One second at C5 with a 40 ms fade at each end.
    (0..TONE_RATE)
        .map(|i| {
            let t = f64::from(i) / f64::from(TONE_RATE);
            let envelope = (t.min(1. - t) / 0.04).min(1.);
            (0.15 * envelope * (std::f64::consts::TAU * 523.25 * t).sin()) as f32
        })
        .collect()
}

/// Each dialog owns a single check. Closing waits for the devices to be
/// released before letting the next meeting or dictation open them.
#[derive(Default)]
pub struct AudioCheck {
    closing: AtomicBool,
    running: Mutex<()>,
    verified: AtomicBool,
}

impl AudioCheck {
    pub fn close(&self) {
        self.closing.store(true, Ordering::Release);
        drop(lock(&self.running));
    }

    pub fn verified(&self) -> bool {
        self.verified.load(Ordering::Acquire)
    }

    pub fn run(
        &self,
        backend: &dyn AudioBackend,
        playback: &dyn AudioPlaybackBackend,
        priority: Vec<DeviceKey>,
        system: bool,
        mix: fn(&[f32], usize) -> Vec<f32>,
        progress: impl FnMut(CheckProgress),
    ) -> Result<CheckResult, String> {
        let _exclusive = self
            .running
            .try_lock()
            .map_err(|_| "An audio check is still running.")?;
        self.verified.store(false, Ordering::Release);
        let probe = Probe {
            backend,
            playback,
            check: self,
            timeout: CHANNEL_TIMEOUT,
            mix,
        };
        let result = probe.run(priority, system, progress)?;
        // Only a full check can certify the default configuration for future meetings.
        self.verified
            .store(system && result.ready(), Ordering::Release);
        Ok(result)
    }
}

struct Probe<'a> {
    backend: &'a dyn AudioBackend,
    playback: &'a dyn AudioPlaybackBackend,
    check: &'a AudioCheck,
    timeout: Duration,
    mix: fn(&[f32], usize) -> Vec<f32>,
}

impl Probe<'_> {
    fn cancelled(&self) -> Result<(), String> {
        if self.check.closing.load(Ordering::Acquire) {
            Err("Audio check canceled.".into())
        } else {
            Ok(())
        }
    }

    fn run(
        &self,
        priority: Vec<DeviceKey>,
        system: bool,
        mut report: impl FnMut(CheckProgress),
    ) -> Result<CheckResult, String> {
        self.cancelled()?;
        let mut state = Session::new(Instant::now());
        // The setup check must also pick up a quiet microphone (-54 dBFS).
        state.mic.signal_threshold = Some(64.);
        let output = Arc::new(Output {
            include_app_audio: true,
            session: Mutex::new(state),
            mix: self.mix,
            send: Box::new(|_, _, _| {}),
        });
        let mut mic = Source::new(DeviceKind::Input, priority);
        mic.check(self.backend, &output, Instant::now());
        let mut result = CheckResult {
            microphone_name: mic
                .stream
                .as_ref()
                .map(|s| s.format().device.name.clone())
                .unwrap_or_default(),
            microphone: self.listen(&output, DeviceKind::Input, None, &mut report)?,
            system_audio: Signal::Disabled,
        };
        self.cancelled()?;
        if !system {
            return Ok(result);
        }
        // Keep the microphone open to preserve Bluetooth duplex routing. Its
        // result is frozen before the tone, even if speakers bleed into it.
        report(CheckProgress {
            system: true,
            remaining_ms: self.timeout.as_millis() as u64,
            level: 0.,
        });
        self.cancelled()?;
        let cue = Arc::new(AtomicBool::new(false));
        let tone = self
            .playback
            .start_stream(
                PlaybackSamples::Cued(Arc::new(test_tone()), cue.clone()),
                TONE_RATE,
                1,
                0,
            )
            .ok();
        self.cancelled()?;
        let mut speakers = Source::new(DeviceKind::Loopback, vec![]);
        speakers.check(self.backend, &output, Instant::now());
        self.cancelled()?;
        if speakers.stream.is_some() {
            cue.store(true, Ordering::Release);
        }
        let heard = self.listen(&output, DeviceKind::Loopback, tone.as_ref(), &mut report)?;
        result.system_audio = if tone.is_none() && matches!(heard, Signal::NoBlocks | Signal::Quiet)
        {
            Signal::ToneFailed
        } else {
            heard
        };
        Ok(result)
    }

    fn listen(
        &self,
        output: &Output,
        kind: DeviceKind,
        tone: Option<&PlaybackHandle>,
        report: &mut impl FnMut(CheckProgress),
    ) -> Result<Signal, String> {
        let deadline = Instant::now() + self.timeout;
        loop {
            self.cancelled()?;
            let now = Instant::now();
            let h = lock(&output.session).channel(kind).snapshot(now);
            if !h.active {
                return Ok(Signal::OpenFailed);
            }
            let remaining = deadline.saturating_duration_since(now);
            let db = 20. * h.rms.max(1. / 32768.).log10();
            report(CheckProgress {
                system: kind == DeviceKind::Loopback,
                remaining_ms: remaining.as_millis() as u64,
                level: (1. + db / 65.).clamp(0., 1.),
            });
            if h.signal_windows > 0
                && (remaining.is_zero() || tone.is_none_or(PlaybackHandle::is_finished))
            {
                return Ok(Signal::Detected);
            }
            if remaining.is_zero() {
                return Ok(if h.receiving {
                    Signal::Quiet
                } else {
                    Signal::NoBlocks
                });
            }
            std::thread::sleep(remaining.min(POLL));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FakeAudioBackend, FakeAudioSource, FakePlaybackBackend};

    fn backend(level: f32) -> FakeAudioBackend {
        FakeAudioBackend::scripted(FakeAudioSource::Sine {
            freq_hz: 440.,
            amplitude: level,
            duration_ms: 900,
            sample_rate: 16000,
            channels: 1,
        })
    }
    fn mono(x: &[f32], _: usize) -> Vec<f32> {
        x.to_vec()
    }

    #[test]
    fn quiet_room_and_output_use_different_thresholds() {
        for (level, expected) in [
            (0., Signal::Quiet),
            (0.004, Signal::Quiet),
            (0.1, Signal::Detected),
        ] {
            let check = AudioCheck::default();
            let playback = FakePlaybackBackend::new();
            let capture = backend(level);
            let probe = Probe {
                backend: &capture,
                playback: &playback,
                check: &check,
                timeout: Duration::from_millis(450),
                mix: mono,
            };
            let mut stages = vec![];
            let result = probe
                .run(vec![], true, |p| {
                    stages.push(p.system);
                    if playback.started_stream_count() > 0 {
                        playback.finish_current();
                    }
                })
                .unwrap();
            assert_eq!(
                result.microphone,
                if level == 0. {
                    Signal::Quiet
                } else {
                    Signal::Detected
                }
            );
            assert_eq!(result.system_audio, expected);
            assert_eq!(result.ready(), level > 0.01);
            assert_eq!(result.microphone_name, "Fake USB Microphone");
            assert!(stages.is_sorted() && stages.contains(&false) && stages.contains(&true));
            assert_eq!(playback.stopped_stream_count(), 1);
        }
    }

    #[test]
    fn only_setup_includes_the_apps_own_audio_in_the_system_mix() {
        use crate::backend::{FrameCallback, StreamErrorCallback, TimedFrameCallback};
        use crate::{
            AudioDevice, AudioResult, CaptureStream, StreamConfig, meeting::MeetingCapture,
        };

        struct Monitor {
            inner: FakeAudioBackend,
            include: Mutex<Vec<bool>>,
        }
        impl AudioBackend for Monitor {
            fn list_input_devices(&self) -> AudioResult<Vec<AudioDevice>> {
                self.inner.list_input_devices()
            }
            fn list_loopback_devices(&self) -> AudioResult<Vec<AudioDevice>> {
                self.inner.list_loopback_devices()
            }
            fn open_capture(
                &self,
                _: &StreamConfig,
                _: FrameCallback,
                _: StreamErrorCallback,
            ) -> AudioResult<Box<dyn CaptureStream>> {
                panic!("meeting source must use timed capture");
            }
            fn open_meeting_capture(
                &self,
                cfg: &StreamConfig,
                include: bool,
                frames: TimedFrameCallback,
                errors: StreamErrorCallback,
            ) -> AudioResult<Box<dyn CaptureStream>> {
                if cfg.kind == DeviceKind::Loopback {
                    lock(&self.include).push(include);
                }
                self.inner
                    .open_meeting_capture(cfg, include, frames, errors)
            }
        }
        let backend = Arc::new(Monitor {
            inner: backend(0.1),
            include: Mutex::default(),
        });
        let playback = FakePlaybackBackend::new();
        let check = AudioCheck::default();
        let probe = Probe {
            backend: &*backend,
            playback: &playback,
            check: &check,
            timeout: Duration::ZERO,
            mix: mono,
        };
        probe.run(vec![], true, |_| {}).unwrap();
        let meeting =
            MeetingCapture::start(backend.clone(), vec![], true, mono, |_, _, _| {}).unwrap();
        drop(meeting);
        assert_eq!(*lock(&backend.include), [true, false]);
    }

    #[test]
    fn microphone_only_and_cancel_never_play_or_open_the_output() {
        let check = AudioCheck::default();
        let playback = FakePlaybackBackend::new();
        let mic = backend(0.005);
        let result = check
            .run(&mic, &playback, vec![], false, mono, |p| assert!(!p.system))
            .unwrap();
        assert!(result.ready());
        assert!(!check.verified());
        assert_eq!(result.system_audio, Signal::Disabled);
        check.close();
        assert!(
            check
                .run(&mic, &playback, vec![], true, mono, |_| panic!(
                    "already canceled"
                ))
                .is_err()
        );
        assert_eq!(playback.started_stream_count(), 0);
    }

    #[test]
    fn no_packets_open_failure_and_output_failure_are_distinct() {
        let (backend, _) = FakeAudioBackend::manual(16000, 1);
        let playback = FakePlaybackBackend::new();
        let check = AudioCheck::default();
        let probe = Probe {
            backend: &*backend,
            playback: &playback,
            check: &check,
            timeout: Duration::ZERO,
            mix: mono,
        };
        let result = probe.run(vec![], true, |_| {}).unwrap();
        assert_eq!(result.microphone, Signal::NoBlocks);
        assert_eq!(result.system_audio, Signal::OpenFailed);
        let mut speakers = backend.list_input_devices().unwrap().remove(0);
        speakers.kind = DeviceKind::Loopback;
        backend.set_loopback_devices(vec![speakers]);
        playback.fail_next_stream("no device");
        let result = probe.run(vec![], true, |_| {}).unwrap();
        assert_eq!(result.system_audio, Signal::ToneFailed);
    }

    #[test]
    fn close_cancels_a_probe_and_waits_for_the_input_to_stop() {
        let (backend, inject) = FakeAudioBackend::manual(16000, 1);
        let check = AudioCheck::default();
        let playback = FakePlaybackBackend::new();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            let job = s.spawn(|| {
                check.run(&*backend, &playback, vec![], true, mono, |_| {
                    let _ = tx.send(());
                })
            });
            rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(
                check
                    .run(&*backend, &playback, vec![], true, mono, |_| {})
                    .is_err()
            );
            check.close();
            assert!(!inject.push_frames(vec![0.1; 160]));
            assert!(job.join().unwrap().is_err());
        });
        assert_eq!(playback.started_stream_count(), 0);
    }
}
