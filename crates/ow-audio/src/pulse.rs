//! Pinned Linux monitor capture. PulseAudio and PipeWire-Pulse both accept
//! a no-move flag at stream creation. A device name alone is insufficient.
#[cfg(target_os = "linux")]
mod native;

use crate::backend::{
    AudioDevice, CaptureStream, CaptureStreamFormat, DeviceKind, StreamConfig, StreamErrorCallback,
    TimedFrameCallback, downmix_loopback_frames_bs775,
};
use crate::{AudioError, AudioResult, monitor_clock::MonitorClock};
use std::{
    ffi::{CStr, CString},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const RATE: u32 = 48_000;
const FRAGMENT_FRAMES: usize = 4800;
const DEADLINE: Duration = Duration::from_secs(3);
const PA_STREAM_DONT_MOVE: u32 = 0x0200;
const PA_STREAM_ADJUST_LATENCY: u32 = 0x2000;

// pulse/channelmap.h positions in the order expected by BS.775 downmixing.
// libpulse's default order can put the center or LFE in a different slot.
#[repr(C)]
#[derive(Clone)]
struct ChannelMap {
    channels: u8,
    positions: [i32; 32],
}

impl ChannelMap {
    fn for_output(channels: u16) -> Self {
        const FL: i32 = 1;
        const FR: i32 = 2;
        const FC: i32 = 3;
        const REAR_L: i32 = 5;
        const REAR_R: i32 = 6;
        const LFE: i32 = 7;
        const SIDE_L: i32 = 10;
        const SIDE_R: i32 = 11;
        let layout: &[i32] = match channels {
            1 => &[0],
            3 => &[FL, FR, FC],
            4 => &[FL, FR, REAR_L, REAR_R],
            5 => &[FL, FR, FC, REAR_L, REAR_R],
            6 => &[FL, FR, FC, LFE, REAR_L, REAR_R],
            8 => &[FL, FR, FC, LFE, SIDE_L, SIDE_R, REAR_L, REAR_R],
            _ => &[FL, FR],
        };
        let mut positions = [-1; 32];
        positions[..layout.len()].copy_from_slice(layout);
        Self {
            channels: layout.len() as u8,
            positions,
        }
    }
}

#[derive(Clone)]
struct Request {
    monitor: CString,
    map: ChannelMap,
    channels: u16,
    flags: u32,
    fragment_bytes: u32,
}

impl Request {
    fn new(
        device: &AudioDevice,
        config: &StreamConfig,
    ) -> AudioResult<(Self, CaptureStreamFormat)> {
        if device.kind != DeviceKind::Loopback
            || config.kind != DeviceKind::Loopback
            || device.id.trim().is_empty()
            || !(1..=32).contains(&device.channels)
        {
            return Err(AudioError::InvalidFormat(
                "Expected a verified output monitor.".into(),
            ));
        }
        let monitor = CString::new(device.id.as_bytes())
            .map_err(|_| AudioError::InvalidFormat("Invalid monitor name.".into()))?;
        let map = ChannelMap::for_output(device.channels);
        let channels = u16::from(map.channels);
        let output = config
            .preferred_channels
            .filter(|c| matches!(c, 1 | 2))
            .unwrap_or(channels.min(2));
        Ok((
            Self {
                monitor,
                map,
                channels,
                flags: PA_STREAM_DONT_MOVE | PA_STREAM_ADJUST_LATENCY,
                fragment_bytes: (FRAGMENT_FRAMES * usize::from(channels) * size_of::<f32>()) as u32,
            },
            CaptureStreamFormat {
                sample_rate: RATE,
                channels: output,
                device: device.clone(),
            },
        ))
    }
}

struct Fragment<'a> {
    source: &'a CStr,
    // PulseAudio represents a hole as a null pointer with positive length.
    data: Option<&'a [u8]>,
    len: usize,
}

impl Fragment<'_> {
    fn decode(&self, request: &Request, buffer: &mut Vec<f32>) -> Result<(), String> {
        if self.source != request.monitor.as_c_str() {
            return Err("The audio service moved the monitor. Recording stopped.".into());
        }
        let stride = size_of::<f32>() * usize::from(request.channels);
        if self.len == 0
            || self.len > stride * RATE as usize * 3
            || !self.len.is_multiple_of(stride)
        {
            return Err("Malformed PulseAudio monitor fragment.".into());
        }
        buffer.clear();
        if let Some(bytes) = self.data {
            if self.len != bytes.len() {
                return Err("Truncated PulseAudio monitor fragment.".into());
            }
            buffer.extend(bytes.as_chunks::<4>().0.iter().map(|&raw| {
                let value = f32::from_le_bytes(raw);
                if value.is_finite() {
                    value.clamp(-1., 1.)
                } else {
                    0.
                }
            }));
        } else {
            buffer.resize(self.len / size_of::<f32>(), 0.);
        }
        Ok(())
    }
}

/// A nonempty peek (including a hole) must be paired with exactly one discard.
trait Reader {
    fn peek(&mut self) -> Result<Option<Fragment<'_>>, String>;
    fn discard(&mut self) -> Result<(), String>;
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
        if let Some(handle) = self.thread.take()
            && handle.thread().id() != thread::current().id()
        {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(target_os = "linux")]
pub(super) fn available() -> bool {
    native::available()
}

#[cfg(target_os = "linux")]
pub(super) fn open(
    device: &AudioDevice,
    config: &StreamConfig,
    on_frames: TimedFrameCallback,
    on_error: StreamErrorCallback,
) -> AudioResult<Box<dyn CaptureStream>> {
    start(
        device,
        config,
        on_frames,
        on_error,
        native::Connection::connect,
    )
}

fn start<R: Reader>(
    device: &AudioDevice,
    config: &StreamConfig,
    mut on_frames: TimedFrameCallback,
    mut on_error: StreamErrorCallback,
    connect: impl FnOnce(&Request) -> Result<R, String> + Send + 'static,
) -> AudioResult<Box<dyn CaptureStream>> {
    let (request, format) = Request::new(device, config)?;
    let output = format.channels;
    let active = Arc::new(AtomicBool::new(true));
    let running = active.clone();
    let (ready, rx) = mpsc::channel();
    let handle = thread::Builder::new()
        .name("ow-pulse-monitor".into())
        .spawn(move || {
            let mut ready = Some(ready);
            let session = || -> Result<(), String> {
                let mut reader = connect(&request)?;
                let mut clock = MonitorClock::default();
                let mut samples = Vec::new();
                let mut last = Instant::now();
                while running.load(Ordering::Acquire) {
                    if last.elapsed() >= DEADLINE {
                        return Err("Timed out waiting for monitor audio.".into());
                    }
                    let Some(fragment) = reader.peek()? else {
                        thread::park_timeout(Duration::from_millis(5));
                        continue;
                    };
                    let hole = fragment.data.is_none();
                    let decoded = fragment.decode(&request, &mut samples);
                    reader.discard()?;
                    decoded?;
                    if !running.load(Ordering::Acquire) {
                        break;
                    }
                    // A quiet PCM frame proves startup. A lost fragment does not.
                    if hole && ready.is_some() {
                        continue;
                    }
                    if let Some(sender) = ready.take()
                        && sender.send(Ok(())).is_err()
                    {
                        break;
                    }
                    last = Instant::now();
                    let frames = samples.len() / usize::from(request.channels);
                    let stamp = clock.stamp(frames, RATE, last);
                    if output == request.channels {
                        on_frames(stamp, &samples);
                    } else {
                        on_frames(
                            stamp,
                            &downmix_loopback_frames_bs775(&samples, request.channels, output),
                        );
                    }
                }
                Ok(())
            };
            let result = session();
            if running.swap(false, Ordering::AcqRel)
                && let Err(reason) = result
            {
                if let Some(sender) = ready {
                    let _ = sender.send(Err(reason));
                } else {
                    on_error(reason);
                }
            }
        })?;
    let stream = Capture {
        format,
        active,
        thread: Some(handle),
    };
    rx.recv_timeout(DEADLINE)
        .map_err(|_| AudioError::StreamOpenFailed("The PulseAudio monitor did not start.".into()))?
        .map_err(AudioError::StreamOpenFailed)?;
    Ok(Box::new(stream))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{LinuxAudioServerKind, LinuxMonitorSource};

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires the libpulse.so.0 client library"]
    fn native_symbols_load_without_contacting_the_audio_server() {
        assert!(super::available());
    }

    enum Event {
        Samples(&'static CStr, Vec<u8>),
        Hole(usize),
        Disconnected,
    }
    struct Fake {
        incoming: mpsc::Receiver<Event>,
        current: Option<Event>,
        dropped: mpsc::Sender<()>,
    }

    impl Reader for Fake {
        fn peek(&mut self) -> Result<Option<Fragment<'_>>, String> {
            assert!(
                self.current.is_none(),
                "the previous peek was not discarded"
            );
            self.current = self.incoming.try_recv().ok();
            match &self.current {
                Some(Event::Samples(source, data)) => Ok(Some(Fragment {
                    source,
                    data: Some(data),
                    len: data.len(),
                })),
                Some(Event::Hole(len)) => Ok(Some(Fragment {
                    source: c"speakers.monitor",
                    data: None,
                    len: *len,
                })),
                Some(Event::Disconnected) => Err("server disconnected".into()),
                None => Ok(None),
            }
        }
        fn discard(&mut self) -> Result<(), String> {
            assert!(self.current.take().is_some(), "double discard");
            self.dropped.send(()).unwrap();
            Ok(())
        }
    }
    fn fixture() -> (mpsc::Sender<Event>, mpsc::Receiver<()>, Fake) {
        let (send, incoming) = mpsc::channel();
        let (dropped, ack) = mpsc::channel();
        (
            send,
            ack,
            Fake {
                incoming,
                current: None,
                dropped,
            },
        )
    }
    fn device() -> AudioDevice {
        LinuxMonitorSource {
            id: "speakers.monitor".into(),
            name: "Monitor of Speakers".into(),
            sink_name: Some("speakers".into()),
            channels: 2,
            sample_rate: 44_100,
            is_default_sink_monitor: true,
        }
        .to_audio_device(LinuxAudioServerKind::PipeWirePulse)
    }
    fn config() -> StreamConfig {
        StreamConfig {
            kind: DeviceKind::Loopback,
            device_id: Some("speakers.monitor".into()),
            preferred_channels: Some(1),
            preferred_sample_rate: Some(16_000),
        }
    }

    #[test]
    fn pinned_monitor_keeps_lfe_in_downmix_slot_for_surround() {
        for channels in [6, 8] {
            let mut speakers = device();
            speakers.channels = channels;
            let (request, _) = Request::new(&speakers, &config()).unwrap();
            assert_eq!(&request.map.positions[..4], &[1, 2, 3, 7]);
            let mut samples = vec![0.; usize::from(channels)];
            samples[3] = 1.;
            assert_eq!(
                downmix_loopback_frames_bs775(&samples, channels, 1),
                vec![0.]
            );
        }
    }

    #[test]
    fn pinned_monitor_stream_refuses_the_first_wrong_source_incomplete_frame_and_disconnect() {
        for event in [
            Event::Samples(c"microphone", vec![0; 8]),
            Event::Samples(c"speakers.monitor", vec![0; 7]),
            Event::Disconnected,
        ] {
            let (send, _ack, reader) = fixture();
            send.send(event).unwrap();
            let result = start(
                &device(),
                &config(),
                Box::new(|_, _| panic!("forwarded invalid data")),
                Box::new(|_| panic!("opening errors must be synchronous")),
                move |_| Ok(reader),
            );
            assert!(matches!(result, Err(AudioError::StreamOpenFailed(_))));
        }
        let mut mic = device();
        mic.kind = DeviceKind::Input;
        assert!(Request::new(&mic, &config()).is_err());
        mic.kind = DeviceKind::Loopback;
        mic.id = "fake\0.monitor".into();
        assert!(Request::new(&mic, &config()).is_err());
    }

    #[test]
    fn pinned_monitor_forwards_quiet_frames_and_holes_but_stops_before_any_moved_audio() {
        let (send, ack, reader) = fixture();
        let (frames, received) = mpsc::channel();
        let (errors, failed) = mpsc::channel();
        send.send(Event::Hole(8)).unwrap();
        send.send(Event::Samples(c"speakers.monitor", vec![0; 480 * 8]))
            .unwrap();
        let mut stream = start(
            &device(),
            &config(),
            Box::new(move |at, data| frames.send((at, data.to_vec())).unwrap()),
            Box::new(move |s| errors.send(s).unwrap()),
            move |request| {
                assert_eq!(request.flags, 0x2200);
                assert_eq!(request.monitor.as_c_str(), c"speakers.monitor");
                assert_eq!(request.fragment_bytes, 4800 * 2 * 4);
                Ok(reader)
            },
        )
        .unwrap();
        assert_eq!(stream.format().sample_rate, 48_000);
        assert_eq!(stream.format().channels, 1);
        assert!(stream.is_active());
        assert!(stream.requires_audio_blocks());
        let raw = [0.25f32, 0.75]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        send.send(Event::Samples(c"speakers.monitor", raw)).unwrap();
        send.send(Event::Hole(16)).unwrap();
        send.send(Event::Samples(c"headset-mic", vec![0; 8]))
            .unwrap();
        assert!(
            failed
                .recv_timeout(Duration::from_secs(1))
                .unwrap()
                .contains("moved")
        );
        assert!(!stream.is_active());
        stream.stop();
        let blocks: Vec<_> = received.try_iter().collect();
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].1, vec![0.; 480]);
        assert_eq!(blocks[1].1, vec![0.5]);
        assert_eq!(blocks[2].1, vec![0.; 2]);
        assert_eq!(ack.try_iter().count(), 5);
    }

    #[test]
    fn pinned_monitor_disconnect_triggers_reopen_but_clean_stop_does_not() {
        for disconnected in [true, false] {
            let (send, _ack, reader) = fixture();
            let (errors, rx) = mpsc::channel();
            send.send(Event::Samples(c"speakers.monitor", vec![0; 8]))
                .unwrap();
            let mut stream = start(
                &device(),
                &config(),
                Box::new(|_, _| {}),
                Box::new(move |e| errors.send(e).unwrap()),
                move |_| Ok(reader),
            )
            .unwrap();
            if disconnected {
                send.send(Event::Disconnected).unwrap();
                assert!(
                    rx.recv_timeout(Duration::from_secs(1))
                        .unwrap()
                        .contains("disconnected")
                );
            }
            stream.stop();
            stream.stop();
            assert!(rx.try_recv().is_err());
            assert!(send.send(Event::Disconnected).is_err());
        }
    }
}
