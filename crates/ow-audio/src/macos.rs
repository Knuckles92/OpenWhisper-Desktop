//! System audio arrives on CoreAudio or ScreenCaptureKit queues. Copy only
//! audio into a bounded channel. The worker owns and releases the native
//! stream and delivers frames to the same resampler as the other sources.
mod buffers;
#[cfg(target_os = "macos")]
mod sck;
#[cfg(target_os = "macos")]
mod tap;

use crate::backend::{
    AudioDevice, CaptureStream, CaptureStreamFormat, StreamErrorCallback, TimedFrameCallback,
};
use crate::{AudioError, AudioResult};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const RATE: u32 = 48_000;
const STALL: Duration = Duration::from_secs(3);

#[repr(C)]
#[derive(Default)]
struct AudioStreamBasicDescription {
    sample_rate: f64,
    format: u32,
    flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels: u32,
    bits: u32,
    reserved: u32,
}

impl AudioStreamBasicDescription {
    fn float_rate(&self) -> Option<u32> {
        const FLOAT: u32 = 1;
        const BIG_ENDIAN: u32 = 2;
        (self.format == u32::from_be_bytes(*b"lpcm")
            && (8_000.0..=384_000.0).contains(&self.sample_rate)
            && self.flags & (FLOAT | BIG_ENDIAN) == FLOAT
            && self.bits == 32
            && (1..=2).contains(&self.channels))
        .then(|| self.sample_rate.round() as u32)
    }
    fn planar(&self) -> bool {
        self.flags & (1 << 5) != 0
    }
}

struct Packet {
    samples: Vec<f32>,
    channels: u32,
    planar: bool,
    pts: f64,
    host_seconds: f64,
    received: Instant,
}

impl Packet {
    fn timestamp(&self) -> Instant {
        // Both native timestamps use the same host clock. Convert the relative
        // offset only, since Rust's Instant has an intentionally opaque epoch.
        Duration::try_from_secs_f64(self.host_seconds - self.pts)
            .ok()
            .filter(|age| *age < STALL)
            .and_then(|age| self.received.checked_sub(age))
            .unwrap_or(self.received)
    }

    fn unpack(&self, stereo: bool, out: &mut Vec<f32>) {
        out.clear();
        let n = match self.channels {
            1 => self.samples.len(),
            2 => self.samples.len() / 2,
            _ => return,
        };
        let clean = |v: f32| if v.is_finite() { v.clamp(-1., 1.) } else { 0. };
        for i in 0..n {
            let (left, right) = if self.channels == 1 {
                (self.samples[i], self.samples[i])
            } else if self.planar {
                (self.samples[i], self.samples[n + i])
            } else {
                (self.samples[2 * i], self.samples[2 * i + 1])
            };
            if stereo {
                out.extend([clean(left), clean(right)]);
            } else {
                out.push(clean((left + right) * 0.5));
            }
        }
    }
}

struct Capture {
    format: CaptureStreamFormat,
    active: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl CaptureStream for Capture {
    fn format(&self) -> &CaptureStreamFormat {
        &self.format
    }
    fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
            && self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
    fn requires_audio_blocks(&self) -> bool {
        true
    }
    fn stop(&mut self) {
        self.active.store(false, Ordering::Release);
        if let Some(thread) = self.thread.take()
            && thread.thread().id() != thread::current().id()
        {
            let _ = thread.join();
        }
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(target_os = "macos")]
pub(super) fn tap_available() -> bool {
    tap::available()
}

#[cfg(target_os = "macos")]
pub(super) fn open(
    device: &AudioDevice,
    channels: Option<u16>,
    include_app_audio: bool,
    on_frames: TimedFrameCallback,
    on_error: StreamErrorCallback,
) -> AudioResult<Box<dyn CaptureStream>> {
    use crate::backend::{DefaultMacOsLoopbackProbe, MacOsLoopbackProbe};
    if device.id == crate::backend::CORE_AUDIO_TAP_DEVICE_ID {
        if !DefaultMacOsLoopbackProbe.process_tap_available() {
            return Err(AudioError::BackendUnavailable(
                "A Core Audio Process Tap requires macOS 14.2 or later.".into(),
            ));
        }
        return start(
            device,
            channels.or(Some(1)),
            on_frames,
            on_error,
            move |sender| tap::begin(sender, include_app_audio),
        );
    }
    if DefaultMacOsLoopbackProbe
        .macos_major_version()
        .is_none_or(|major| major < 13)
        || !DefaultMacOsLoopbackProbe.screen_recording_preflight()
    {
        return Err(AudioError::BackendUnavailable(
            "ScreenCaptureKit needs macOS 13 or later and Screen Recording permission.".into(),
        ));
    }
    start(device, channels, on_frames, on_error, move |sender| {
        sck::begin(sender, include_app_audio).map(|session| (session, RATE))
    })
}

fn start<Session>(
    device: &AudioDevice,
    channels: Option<u16>,
    mut on_frames: TimedFrameCallback,
    mut on_error: StreamErrorCallback,
    begin: impl FnOnce(SyncSender<Packet>) -> Result<(Session, u32), String> + Send + 'static,
) -> AudioResult<Box<dyn CaptureStream>> {
    let active = Arc::new(AtomicBool::new(true));
    let running = active.clone();
    let stereo = channels != Some(1);
    let (ready_tx, ready_rx) = mpsc::channel();
    let handle = thread::Builder::new()
        .name("ow-macos-loopback".into())
        .spawn(move || {
            let (tx, rx) = mpsc::sync_channel(32);
            let (_session, rate) = match begin(tx) {
                Ok(session) => session,
                Err(err) => {
                    let _ = ready_tx.send(Err(err));
                    return;
                }
            };
            if ready_tx.send(Ok(rate)).is_err() {
                return;
            }
            let mut last = Instant::now();
            let mut samples = Vec::new();
            while running.load(Ordering::Acquire) {
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(packet) => {
                        packet.unpack(stereo, &mut samples);
                        if !samples.is_empty() && running.load(Ordering::Acquire) {
                            last = Instant::now();
                            on_frames(packet.timestamp(), &samples);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                if last.elapsed() >= STALL {
                    break;
                }
            }
            if running.swap(false, Ordering::AcqRel) {
                on_error("macOS stopped delivering system audio.".into());
            }
        })?;
    let mut stream = Capture {
        active,
        thread: Some(handle),
        format: CaptureStreamFormat {
            sample_rate: RATE,
            channels: if stereo { 2 } else { 1 },
            device: device.clone(),
        },
    };
    // Do not start the first-block deadline while a system prompt is open.
    stream.format.sample_rate = ready_rx
        .recv()
        .map_err(|_| AudioError::StreamOpenFailed("macOS system audio worker exited.".into()))?
        .map_err(AudioError::StreamOpenFailed)?;
    Ok(Box::new(stream))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{FakeMacOsLoopbackProbe, probe_macos_loopback_with};

    fn device() -> AudioDevice {
        probe_macos_loopback_with(&FakeMacOsLoopbackProbe {
            screen_recording_granted: true,
            macos_major_version: Some(13),
            virtual_devices: vec![],
        })
        .device
        .unwrap()
    }

    fn packet(samples: Vec<f32>, planar: bool) -> Packet {
        Packet {
            samples,
            planar,
            channels: 2,
            pts: 14.25,
            host_seconds: 14.375,
            received: Instant::now(),
        }
    }

    #[test]
    fn format_is_native_float_pcm_and_handles_planar_interleaved_and_mono() {
        let pcm = u32::from_be_bytes(*b"lpcm");
        let format = |sample_rate, flags, bits, channels| AudioStreamBasicDescription {
            format: pcm,
            sample_rate,
            flags,
            bits,
            channels,
            ..Default::default()
        };
        assert!(format(48000., 1 | 32, 32, 2).planar());
        assert_eq!(format(48000., 1, 32, 1).float_rate(), Some(RATE));
        assert_eq!(format(44100., 1, 32, 2).float_rate(), Some(44100));
        assert!(format(48000., 3, 32, 2).float_rate().is_none());
        assert!(format(48000., 0, 16, 2).float_rate().is_none());
        assert!(format(f64::NAN, 1, 32, 2).float_rate().is_none());
        assert!(format(48000., 1, 32, 6).float_rate().is_none());
        let mut result = vec![];
        for block in [
            packet(vec![0.25, 0.5, -0.25, 1.0, 0.1], true),
            packet(vec![0.25, -0.25, 0.5, 1.0, 0.1], false),
        ] {
            block.unpack(false, &mut result);
            assert_eq!(result, vec![0., 0.75]);
            block.unpack(true, &mut result);
            assert_eq!(result, vec![0.25, -0.25, 0.5, 1.0]);
        }
        let mut mono = packet(vec![2., -1.5, f32::NAN], false);
        mono.channels = 1;
        mono.unpack(true, &mut result);
        assert_eq!(result, vec![1., 1., -1., -1., 0., 0.]);
    }

    #[test]
    fn bad_or_unrelated_presentation_time_uses_arrival_time() {
        let mut block = packet(vec![0., 0.], true);
        for bad in [f64::NAN, f64::NEG_INFINITY, 0., 15.] {
            block.pts = bad;
            assert_eq!(block.timestamp(), block.received);
        }
    }

    #[test]
    fn worker_forwards_pts_waits_for_open_and_disposes_once_without_late_callbacks() {
        struct Owner(mpsc::Sender<()>);
        impl Drop for Owner {
            fn drop(&mut self) {
                self.0.send(()).unwrap();
            }
        }
        let (released, disposal) = mpsc::channel();
        let (supply, stream_input) = mpsc::channel();
        let (send, sample) = mpsc::channel();
        let mut stream = start(
            &device(),
            Some(1),
            Box::new(move |when, data| send.send((when, data.to_vec())).unwrap()),
            Box::new(|_| panic!("unexpected capture error")),
            move |source| {
                supply.send(source).unwrap();
                Ok((Owner(released), 44100))
            },
        )
        .unwrap();
        assert!(stream.is_active());
        assert!(stream.requires_audio_blocks());
        assert_eq!(stream.format().sample_rate, 44100);
        assert_eq!(stream.format().channels, 1);
        let input = stream_input.recv().unwrap();
        let block = packet(vec![0.5, 1.0], false);
        let then = block.received - Duration::from_millis(125);
        input.send(block).unwrap();
        assert_eq!(
            sample.recv_timeout(Duration::from_secs(1)).unwrap(),
            (then, vec![0.75])
        );
        stream.stop();
        assert!(!stream.is_active());
        stream.stop();
        drop(stream);
        assert_eq!(disposal.try_iter().count(), 1);
        assert!(input.send(packet(vec![0., 0.], true)).is_err());
    }

    #[test]
    fn refused_start_and_ended_native_stream_report_failure() {
        let failure = start::<()>(
            &device(),
            None,
            Box::new(|_, _| {}),
            Box::new(|_| {}),
            |_| Err("No shareable display".into()),
        );
        assert!(
            matches!(failure,Err(AudioError::StreamOpenFailed(ref reason)) if reason.contains("display"))
        );
        let (failures, rx) = mpsc::channel();
        let stream = start(
            &device(),
            Some(2),
            Box::new(|_, _| {}),
            Box::new(move |s| failures.send(s).unwrap()),
            |_| Ok(((), RATE)),
        )
        .unwrap();
        assert!(
            rx.recv_timeout(Duration::from_secs(1))
                .unwrap()
                .contains("stopped delivering")
        );
        assert!(!stream.is_active());
    }
}
