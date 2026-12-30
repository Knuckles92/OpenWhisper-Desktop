//! Audio device identity/ranking, [`AudioBackend`] trait, deterministic
//! [`FakeAudioBackend`] for tests, real [`CpalAudioBackend`] (Windows WASAPI mic + loopback,
//! Linux PipeWire/PulseAudio `.monitor` loopback seam, macOS CoreAudio/ScreenCaptureKit seam).

use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::{Deserialize, Serialize};

use crate::dsp::{
    DEFAULT_CAPTURE_SAMPLE_RATE_HZ, TARGET_SAMPLE_RATE_HZ, downmix_bs775_to_mono_f32,
    downmix_bs775_to_stereo_f32,
};
use crate::error::{AudioError, AudioResult};

/// Marker substring present on WASAPI loopback endpoints in PortAudio-style names.
pub const LOOPBACK_MARKER: &str = "[Loopback]";

/// Suffix identifying Linux PulseAudio / PipeWire-Pulse sink monitor sources.
pub const LINUX_MONITOR_SUFFIX: &str = ".monitor";

/// Canonical device ID for macOS ScreenCaptureKit system-audio loopback mix.
pub const SCREENCAPTUREKIT_DEVICE_ID: &str = "screencapturekit-system-mix";
/// Canonical device ID for macOS 14.2+ Core Audio Process Tap.
pub const CORE_AUDIO_TAP_DEVICE_ID: &str = "coreaudio-process-tap";

pub(crate) fn macos_native_mix(id: &str) -> bool {
    matches!(id, CORE_AUDIO_TAP_DEVICE_ID | SCREENCAPTUREKIT_DEVICE_ID)
}

/// Windows MME Sound Mapper input name.
pub const SOUND_MAPPER_NAME: &str = "Microsoft Sound Mapper - Input";

/// Windows MME device name truncation limit (32-byte buffer minus NUL).
pub const MME_NAME_LIMIT: usize = 31;

const SYSTEM_ALIASES: &[&str] = &[
    "microsoft sound mapper - input",
    "primary sound capture driver",
];

const GENERIC_OUTER_NAMES: &[&str] = &[
    "microphone",
    "microphone array",
    "mic",
    "headset",
    "headset microphone",
    "external microphone",
    "internal microphone",
    "line",
    "line in",
];

// ---------------------------------------------------------------------------
// Device identity & ranking (matches services/audio/audio_devices.py)
// ---------------------------------------------------------------------------

/// Whether a capture device is a microphone input or a system-audio loopback render endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    Input,
    Loopback,
}

/// Stable saved identity of an audio device (`{name, hostapi}`), matching OpenWhisper settings.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DeviceKey {
    pub name: String,
    #[serde(default, alias = "hostapi")]
    pub host_api: String,
}

impl DeviceKey {
    #[must_use]
    pub fn new(name: impl Into<String>, host_api: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            host_api: host_api.into(),
        }
    }
}

/// Described audio capture endpoint returned by [`AudioBackend`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub host_api: String,
    pub kind: DeviceKind,
    pub channels: u16,
    pub default_sample_rate: u32,
    pub is_default: bool,
    pub default_api: bool,
    #[serde(default)]
    pub label: String,
}

impl AudioDevice {
    /// Stable saved key `{name, host_api}` for this device.
    #[must_use]
    pub fn key(&self) -> DeviceKey {
        DeviceKey {
            name: self.name.clone(),
            host_api: self.host_api.clone(),
        }
    }

    /// Human-readable display name.
    #[must_use]
    pub fn display_name(&self) -> String {
        let raw = if self.label.is_empty() {
            self.name.as_str()
        } else {
            self.label.as_str()
        };
        display_name(raw)
    }

    /// Concise device name for compact UI notices/overlays.
    #[must_use]
    pub fn short_name(&self) -> String {
        let raw = if self.label.is_empty() {
            self.name.as_str()
        } else {
            self.label.as_str()
        };
        short_name(raw)
    }
}

/// True if `name` is one of Windows' built-in system default aliases.
#[must_use]
pub fn is_system_alias(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SYSTEM_ALIASES.contains(&lower.as_str())
}

/// Strip Windows `"2- "` duplicate numbering prefixes (at start or right after `'('`).
fn strip_duplicate_prefix(name: &str) -> String {
    let bytes = name.as_bytes();
    let mut out = String::with_capacity(name.len());
    let mut i = 0;
    while i < bytes.len() {
        let at_boundary = i == 0 || bytes[i - 1] == b'(';
        if at_boundary && bytes[i].is_ascii_digit() {
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j + 1 < bytes.len() && bytes[j] == b'-' && bytes[j + 1] == b' ' {
                i = j + 2;
                continue;
            }
        }
        let ch = name[i..].chars().next().expect("valid utf-8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out.trim().to_owned()
}

/// Strip trailing ALSA `(hw:X,Y)` hardware suffixes.
fn strip_hw_suffix(name: &str) -> String {
    let trimmed = name.trim_end();
    if let Some(open) = trimmed.rfind("(hw:")
        && trimmed.ends_with(')')
    {
        let inner = &trimmed[open + 4..trimmed.len() - 1];
        let mut parts = inner.split(',');
        if let (Some(a), Some(b), None) = (parts.next(), parts.next(), parts.next())
            && !a.is_empty()
            && !b.is_empty()
            && a.bytes().all(|c| c.is_ascii_digit())
            && b.bytes().all(|c| c.is_ascii_digit())
        {
            return trimmed[..open].trim_end().to_owned();
        }
    }
    trimmed.to_owned()
}

/// Format a raw driver device name for human display (matches `audio_devices.display_name`).
#[must_use]
pub fn display_name(name: &str) -> String {
    let mut shown = strip_hw_suffix(&strip_duplicate_prefix(name));
    let opens = shown.chars().filter(|&c| c == '(').count();
    let closes = shown.chars().filter(|&c| c == ')').count();
    if opens > closes {
        shown = shown.trim_end().to_owned();
        shown.push(')');
    }
    // Collapse whitespace right before ')'.
    while shown.contains(" )") {
        shown = shown.replace(" )", ")");
    }
    shown
}

/// Extract the distinctive portion of a device name, e.g. `"Microphone (Blue Snowball)"` -> `"Blue Snowball"`.
#[must_use]
pub fn short_name(name: &str) -> String {
    let shown = display_name(name);
    if let (Some(open), Some(close)) = (shown.find('('), shown.rfind(')'))
        && close == shown.len() - 1
        && open < close
    {
        let outer = shown[..open].trim().to_ascii_lowercase();
        let inner = shown[open + 1..close].trim();
        if GENERIC_OUTER_NAMES.contains(&outer.as_str()) && !inner.is_empty() {
            return inner.to_owned();
        }
    }
    shown
}

/// Strip leading `"Windows "` from host API names (e.g. `"Windows WASAPI"` -> `"WASAPI"`).
#[must_use]
pub fn hostapi_label(host_api: &str) -> &str {
    host_api.strip_prefix("Windows ").unwrap_or(host_api)
}

/// Deduplicate and drop blank entries from a saved microphone priority list.
#[must_use]
pub fn normalize_priority(entries: &[DeviceKey]) -> Vec<DeviceKey> {
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for entry in entries {
        if entry.name.trim().is_empty() {
            continue;
        }
        let key = (entry.host_api.clone(), entry.name.clone());
        if seen.insert(key) {
            result.push(entry.clone());
        }
    }
    result
}

fn same_without_duplicate_prefix(a: &str, b: &str) -> bool {
    strip_duplicate_prefix(a) == strip_duplicate_prefix(b)
}

fn same_but_truncated(a: &str, b: &str) -> bool {
    for (cut, whole) in [(a, b), (b, a)] {
        if cut.chars().count() != MME_NAME_LIMIT || cut == whole {
            continue;
        }
        let short = strip_duplicate_prefix(cut);
        if !short.is_empty() && strip_duplicate_prefix(whole).starts_with(&short) {
            return true;
        }
    }
    false
}

fn same_without_hw_suffix(a: &str, b: &str) -> bool {
    strip_duplicate_prefix(&strip_hw_suffix(a)) == strip_duplicate_prefix(&strip_hw_suffix(b))
}

/// Deterministically match a saved [`DeviceKey`] against the current device list
/// using OpenWhisper's 4-rung matching ladder (`audio_devices.match_entry`).
#[must_use]
pub fn match_device<'a>(entry: &DeviceKey, devices: &'a [AudioDevice]) -> Option<&'a AudioDevice> {
    if entry.name.is_empty() {
        return None;
    }
    let groups: [Vec<&AudioDevice>; 3] = [
        devices
            .iter()
            .filter(|d| d.host_api == entry.host_api)
            .collect(),
        devices
            .iter()
            .filter(|d| d.host_api != entry.host_api && d.default_api)
            .collect(),
        devices
            .iter()
            .filter(|d| d.host_api != entry.host_api && !d.default_api)
            .collect(),
    ];
    let rungs: [fn(&str, &str) -> bool; 4] = [
        |a, b| a == b,
        same_without_duplicate_prefix,
        same_but_truncated,
        same_without_hw_suffix,
    ];
    for group in &groups {
        for rung in rungs {
            for &device in group {
                if rung(&entry.name, &device.name) {
                    return Some(device);
                }
            }
        }
    }
    None
}

/// Rank capture candidates best-first: saved priority matches, then default input,
/// then Windows Sound Mapper (on Windows) if present, skipping excluded keys.
#[must_use]
pub fn ranked_candidates(
    priority: &[DeviceKey],
    devices: &[AudioDevice],
    exclude: &[DeviceKey],
) -> Vec<AudioDevice> {
    let ranked = ranked_replacements(priority, devices, exclude);
    if !ranked.is_empty() {
        return ranked;
    }
    // Preserve the startup fallback on systems where no default was flagged.
    let mut seen_ids = HashSet::new();
    devices
        .iter()
        .filter(|dev| !exclude.contains(&dev.key()) && seen_ids.insert(&dev.id))
        .cloned()
        .collect()
}

/// A live take may only move to an explicitly ranked device or the system
/// default. Never start listening on an arbitrary remaining input.
pub(crate) fn ranked_replacements(
    priority: &[DeviceKey],
    devices: &[AudioDevice],
    exclude: &[DeviceKey],
) -> Vec<AudioDevice> {
    let excluded: HashSet<(&str, &str)> = exclude
        .iter()
        .map(|k| (k.host_api.as_str(), k.name.as_str()))
        .collect();
    let mut ranked = Vec::new();
    let mut seen_ids = HashSet::new();

    let mut consider = |device: Option<&AudioDevice>| {
        if let Some(dev) = device
            && !excluded.contains(&(dev.host_api.as_str(), dev.name.as_str()))
            && seen_ids.insert(dev.id.clone())
        {
            ranked.push(dev.clone());
        }
    };

    for entry in normalize_priority(priority) {
        if !excluded.contains(&(entry.host_api.as_str(), entry.name.as_str())) {
            consider(match_device(&entry, devices));
        }
    }
    consider(devices.iter().find(|d| d.is_default));
    if cfg!(target_os = "windows") {
        consider(
            devices
                .iter()
                .find(|d| d.host_api == "MME" && d.name == SOUND_MAPPER_NAME),
        );
    }
    // The default macOS system mix can refuse to start even if the tap API
    // exists. Keep separately permitted audio routes in discovery order.
    if devices
        .first()
        .is_some_and(|device| macos_native_mix(&device.id))
    {
        for device in devices.iter().filter(|d| d.kind == DeviceKind::Loopback) {
            consider(Some(device));
        }
    }
    ranked
}

// ---------------------------------------------------------------------------
// AudioBackend & CaptureStream traits
// ---------------------------------------------------------------------------

/// Requested stream parameters when opening a capture stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamConfig {
    /// Specific device ID to open, or `None` to use the default device for `kind`.
    pub device_id: Option<String>,
    /// Input microphone or system-audio loopback.
    pub kind: DeviceKind,
    /// Preferred sample rate in Hz (backends may fall back to device native rate).
    pub preferred_sample_rate: Option<u32>,
    /// Preferred channel count (backends may fall back to device native channels).
    pub preferred_channels: Option<u16>,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            device_id: None,
            kind: DeviceKind::Input,
            preferred_sample_rate: Some(TARGET_SAMPLE_RATE_HZ),
            preferred_channels: Some(1),
        }
    }
}

/// Actual negotiated format of an opened capture stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureStreamFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub device: AudioDevice,
}

/// Callback invoked with interleaved normalized `f32` frames (`[-1.0, 1.0]`).
pub type FrameCallback = Box<dyn FnMut(&[f32]) + Send + 'static>;

/// Presentation time of the first sample, or delivery time on untimed sources.
pub type TimedFrameCallback = Box<dyn FnMut(std::time::Instant, &[f32]) + Send + 'static>;

fn delivery_time(mut on_frames: TimedFrameCallback) -> FrameCallback {
    Box::new(move |samples| on_frames(std::time::Instant::now(), samples))
}

/// Callback invoked when the underlying capture stream encounters a runtime error.
pub type StreamErrorCallback = Box<dyn FnMut(String) + Send + 'static>;

/// Handle to an active audio capture stream. Dropping stops and closes the stream.
pub trait CaptureStream: Send {
    /// Negotiated stream format and active device metadata.
    fn format(&self) -> &CaptureStreamFormat;

    /// True while the capture stream is actively delivering audio.
    fn is_active(&self) -> bool;

    /// A live microphone must keep delivering blocks, including silence.
    /// A quiet WASAPI render endpoint can legitimately stop delivering packets.
    fn requires_audio_blocks(&self) -> bool {
        self.format().device.kind == DeviceKind::Input
    }

    /// Stop and close the capture stream.
    fn stop(&mut self);
}

/// Abstraction over desktop audio capture (microphone inputs and system loopback).
pub trait AudioBackend: Send + Sync {
    /// List available microphone input devices.
    fn list_input_devices(&self) -> AudioResult<Vec<AudioDevice>>;

    /// List available system-audio loopback endpoints (render devices on Windows WASAPI).
    fn list_loopback_devices(&self) -> AudioResult<Vec<AudioDevice>>;

    /// Cheap default-device probe for sessions that follow system changes.
    fn default_device_key(&self, kind: DeviceKind) -> Option<DeviceKey> {
        let devices = match kind {
            DeviceKind::Input => self.list_input_devices(),
            DeviceKind::Loopback => self.list_loopback_devices(),
        }
        .ok()?;
        devices.iter().find(|d| d.is_default).map(AudioDevice::key)
    }

    /// Open and start a capture stream delivering interleaved `f32` samples to `on_frames`.
    fn open_capture(
        &self,
        config: &StreamConfig,
        on_frames: FrameCallback,
        on_error: StreamErrorCallback,
    ) -> AudioResult<Box<dyn CaptureStream>>;

    /// The meeting audio check needs to hear its own test tone. Live meetings
    /// exclude our playback on sources that support process filtering.
    fn open_meeting_capture(
        &self,
        config: &StreamConfig,
        _include_app_audio: bool,
        on_frames: TimedFrameCallback,
        on_error: StreamErrorCallback,
    ) -> AudioResult<Box<dyn CaptureStream>> {
        self.open_capture(config, delivery_time(on_frames), on_error)
    }
}

// ---------------------------------------------------------------------------
// Deterministic FakeAudioBackend for unit tests
// ---------------------------------------------------------------------------

/// Deterministic synthetic audio source for [`FakeAudioBackend`].
#[derive(Debug, Clone)]
pub enum FakeAudioSource {
    Silence {
        duration_ms: u32,
        sample_rate: u32,
        channels: u16,
    },
    Sine {
        freq_hz: f64,
        amplitude: f32,
        duration_ms: u32,
        sample_rate: u32,
        channels: u16,
    },
    SpeechThenSilence {
        speech_freq_hz: f64,
        speech_amp: f32,
        speech_ms: u32,
        silence_ms: u32,
        sample_rate: u32,
        channels: u16,
    },
    Samples {
        samples: Vec<f32>,
        sample_rate: u32,
        channels: u16,
    },
    Sequence(Vec<FakeAudioSource>),
}

impl FakeAudioSource {
    /// Synthesize interleaved `f32` samples, sample rate, and channel count.
    #[must_use]
    pub fn render(&self) -> (Vec<f32>, u32, u16) {
        match self {
            Self::Silence {
                duration_ms,
                sample_rate,
                channels,
            } => {
                let frames = ((u64::from(*sample_rate) * u64::from(*duration_ms)) / 1000) as usize;
                (
                    vec![0.0_f32; frames * usize::from(*channels)],
                    *sample_rate,
                    *channels,
                )
            }
            Self::Sine {
                freq_hz,
                amplitude,
                duration_ms,
                sample_rate,
                channels,
            } => {
                let frames = ((u64::from(*sample_rate) * u64::from(*duration_ms)) / 1000) as usize;
                let ch = usize::from(*channels).max(1);
                let mut out = Vec::with_capacity(frames * ch);
                for i in 0..frames {
                    let t = (i as f64) / f64::from(*sample_rate);
                    let s = *amplitude * (2.0 * PI * *freq_hz * t).sin() as f32;
                    for _ in 0..ch {
                        out.push(s);
                    }
                }
                (out, *sample_rate, *channels)
            }
            Self::SpeechThenSilence {
                speech_freq_hz,
                speech_amp,
                speech_ms,
                silence_ms,
                sample_rate,
                channels,
            } => {
                let (mut speech, sr, ch) = Self::Sine {
                    freq_hz: *speech_freq_hz,
                    amplitude: *speech_amp,
                    duration_ms: *speech_ms,
                    sample_rate: *sample_rate,
                    channels: *channels,
                }
                .render();
                let (silence, _, _) = Self::Silence {
                    duration_ms: *silence_ms,
                    sample_rate: *sample_rate,
                    channels: *channels,
                }
                .render();
                speech.extend(silence);
                (speech, sr, ch)
            }
            Self::Samples {
                samples,
                sample_rate,
                channels,
            } => (samples.clone(), *sample_rate, *channels),
            Self::Sequence(parts) => {
                let mut combined = Vec::new();
                let mut sr = TARGET_SAMPLE_RATE_HZ;
                let mut ch = 1_u16;
                for (idx, part) in parts.iter().enumerate() {
                    let (data, part_sr, part_ch) = part.render();
                    if idx == 0 {
                        sr = part_sr;
                        ch = part_ch;
                    }
                    combined.extend(data);
                }
                (combined, sr, ch)
            }
        }
    }
}

enum FakeInjectionCommand {
    Frames(Vec<f32>),
    Error(String),
    Stop,
}

/// Handle returned by [`FakeAudioBackend::manual`] to push deterministic blocks or errors live.
#[derive(Clone)]
pub struct FakeAudioInjector {
    tx: Arc<Mutex<Option<mpsc::Sender<FakeInjectionCommand>>>>,
}

impl FakeAudioInjector {
    /// Push a block of interleaved `f32` frames to the currently open stream.
    pub fn push_frames(&self, frames: Vec<f32>) -> bool {
        let guard = self.tx.lock().expect("injector mutex poisoned");
        guard
            .as_ref()
            .is_some_and(|tx| tx.send(FakeInjectionCommand::Frames(frames)).is_ok())
    }

    /// Trigger a stream error callback on the currently open stream.
    pub fn trigger_error(&self, message: impl Into<String>) -> bool {
        let guard = self.tx.lock().expect("injector mutex poisoned");
        guard
            .as_ref()
            .is_some_and(|tx| tx.send(FakeInjectionCommand::Error(message.into())).is_ok())
    }
}

enum FakeMode {
    Scripted {
        source: FakeAudioSource,
        block_frames: usize,
        pace: Duration,
        fail_after_blocks: Option<(usize, String)>,
    },
    Manual {
        sample_rate: u32,
        channels: u16,
        injector_slot: Arc<Mutex<Option<mpsc::Sender<FakeInjectionCommand>>>>,
    },
}

/// Deterministic in-memory [`AudioBackend`] for unit and integration tests.
pub struct FakeAudioBackend {
    inputs: Mutex<Vec<AudioDevice>>,
    loopbacks: Mutex<Vec<AudioDevice>>,
    fail_open_ids: Mutex<HashMap<String, String>>,
    mode: Mutex<FakeMode>,
    #[cfg(test)]
    pub(crate) scripted_done: Option<mpsc::Sender<DeviceKind>>,
}

impl FakeAudioBackend {
    /// Build a scripted fake backend with one default microphone and one default loopback.
    #[must_use]
    pub fn scripted(source: FakeAudioSource) -> Self {
        let (_, sr, ch) = source.render();
        let default_mic = AudioDevice {
            id: "fake-mic-0".to_owned(),
            name: "Fake USB Microphone".to_owned(),
            host_api: "FakeAPI".to_owned(),
            kind: DeviceKind::Input,
            channels: ch.max(1),
            default_sample_rate: sr.max(8_000),
            is_default: true,
            default_api: true,
            label: String::new(),
        };
        let default_loopback = AudioDevice {
            id: "fake-loopback-0".to_owned(),
            name: "Fake Speakers [Loopback]".to_owned(),
            host_api: "FakeAPI".to_owned(),
            kind: DeviceKind::Loopback,
            channels: 2,
            default_sample_rate: 48_000,
            is_default: true,
            default_api: true,
            label: String::new(),
        };
        Self {
            inputs: Mutex::new(vec![default_mic]),
            loopbacks: Mutex::new(vec![default_loopback]),
            fail_open_ids: Mutex::new(HashMap::new()),
            #[cfg(test)]
            scripted_done: None,
            mode: Mutex::new(FakeMode::Scripted {
                source,
                block_frames: 320,
                pace: Duration::ZERO,
                fail_after_blocks: None,
            }),
        }
    }

    /// Build a manually driven fake backend where the test pushes exact blocks via [`FakeAudioInjector`].
    #[must_use]
    pub fn manual(sample_rate: u32, channels: u16) -> (Arc<Self>, FakeAudioInjector) {
        let slot = Arc::new(Mutex::new(None));
        let injector = FakeAudioInjector {
            tx: Arc::clone(&slot),
        };
        let default_mic = AudioDevice {
            id: "fake-mic-0".to_owned(),
            name: "Fake Manual Microphone".to_owned(),
            host_api: "FakeAPI".to_owned(),
            kind: DeviceKind::Input,
            channels: channels.max(1),
            default_sample_rate: sample_rate.max(8_000),
            is_default: true,
            default_api: true,
            label: String::new(),
        };
        let backend = Arc::new(Self {
            inputs: Mutex::new(vec![default_mic]),
            loopbacks: Mutex::new(Vec::new()),
            fail_open_ids: Mutex::new(HashMap::new()),
            #[cfg(test)]
            scripted_done: None,
            mode: Mutex::new(FakeMode::Manual {
                sample_rate,
                channels,
                injector_slot: slot,
            }),
        });
        (backend, injector)
    }

    /// Replace the simulated input device list.
    pub fn set_input_devices(&self, devices: Vec<AudioDevice>) {
        *self.inputs.lock().expect("inputs mutex poisoned") = devices;
    }

    /// Replace the simulated loopback device list.
    pub fn set_loopback_devices(&self, devices: Vec<AudioDevice>) {
        *self.loopbacks.lock().expect("loopbacks mutex poisoned") = devices;
    }

    /// Configure a specific device ID to fail on `open_capture` with `error_message`.
    pub fn set_open_failure(&self, device_id: impl Into<String>, error_message: impl Into<String>) {
        self.fail_open_ids
            .lock()
            .expect("fail_open_ids mutex poisoned")
            .insert(device_id.into(), error_message.into());
    }

    /// Configure scripted block size and optional pacing delay between blocks.
    pub fn set_scripted_pacing(&self, block_frames: usize, pace: Duration) {
        let mut mode = self.mode.lock().expect("mode mutex poisoned");
        if let FakeMode::Scripted {
            block_frames: bf,
            pace: p,
            ..
        } = &mut *mode
        {
            *bf = block_frames.max(1);
            *p = pace;
        }
    }

    /// Configure scripted mode to emit an error after `blocks` chunks.
    pub fn set_fail_after_blocks(&self, blocks: usize, message: impl Into<String>) {
        let mut mode = self.mode.lock().expect("mode mutex poisoned");
        if let FakeMode::Scripted {
            fail_after_blocks, ..
        } = &mut *mode
        {
            *fail_after_blocks = Some((blocks, message.into()));
        }
    }

    fn resolve_device(&self, config: &StreamConfig) -> AudioResult<AudioDevice> {
        let list = match config.kind {
            DeviceKind::Input => self.inputs.lock().expect("inputs mutex poisoned").clone(),
            DeviceKind::Loopback => self
                .loopbacks
                .lock()
                .expect("loopbacks mutex poisoned")
                .clone(),
        };
        let found = if let Some(id) = config.device_id.as_deref() {
            list.into_iter().find(|d| d.id == id || d.name == id)
        } else {
            list.iter()
                .find(|d| d.is_default)
                .cloned()
                .or_else(|| list.into_iter().next())
        };
        let device = found.ok_or_else(|| {
            AudioError::DeviceNotFound(format!("No fake {:?} device available", config.kind))
        })?;
        if let Some(reason) = self
            .fail_open_ids
            .lock()
            .expect("fail_open_ids mutex poisoned")
            .get(&device.id)
        {
            return Err(AudioError::StreamOpenFailed(reason.clone()));
        }
        Ok(device)
    }
}

struct FakeCaptureStream {
    format: CaptureStreamFormat,
    active: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    manual_tx: Option<mpsc::Sender<FakeInjectionCommand>>,
    worker: Option<JoinHandle<()>>,
}

impl CaptureStream for FakeCaptureStream {
    fn format(&self) -> &CaptureStreamFormat {
        &self.format
    }

    fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    fn requires_audio_blocks(&self) -> bool {
        // Scripted inputs end when they exhaust the fixture. This is not a disconnect.
        self.manual_tx.is_some() && self.format.device.kind == DeviceKind::Input
    }

    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(tx) = self.manual_tx.take() {
            let _ = tx.send(FakeInjectionCommand::Stop);
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        self.active.store(false, Ordering::Release);
    }
}

impl Drop for FakeCaptureStream {
    fn drop(&mut self) {
        self.stop();
    }
}

impl AudioBackend for FakeAudioBackend {
    fn list_input_devices(&self) -> AudioResult<Vec<AudioDevice>> {
        Ok(self.inputs.lock().expect("inputs mutex poisoned").clone())
    }

    fn list_loopback_devices(&self) -> AudioResult<Vec<AudioDevice>> {
        Ok(self
            .loopbacks
            .lock()
            .expect("loopbacks mutex poisoned")
            .clone())
    }

    fn open_capture(
        &self,
        config: &StreamConfig,
        mut on_frames: FrameCallback,
        mut on_error: StreamErrorCallback,
    ) -> AudioResult<Box<dyn CaptureStream>> {
        let device = self.resolve_device(config)?;
        let active = Arc::new(AtomicBool::new(true));
        let stop_flag = Arc::new(AtomicBool::new(false));

        let mode = self.mode.lock().expect("mode mutex poisoned");
        match &*mode {
            FakeMode::Scripted {
                source,
                block_frames,
                pace,
                fail_after_blocks,
            } => {
                let (samples, sample_rate, channels) = source.render();
                let chunk_samples = (*block_frames).max(1) * usize::from(channels.max(1));
                let pace = *pace;
                let fail_after = fail_after_blocks.clone();
                let format = CaptureStreamFormat {
                    sample_rate,
                    channels,
                    device,
                };
                let active_bg = Arc::clone(&active);
                let stop_bg = Arc::clone(&stop_flag);

                #[cfg(test)]
                let done = self
                    .scripted_done
                    .clone()
                    .map(|sender| (sender, config.kind));
                let worker = thread::Builder::new()
                    .name("ow-fake-capture".to_owned())
                    .spawn(move || {
                        for (idx, chunk) in samples.chunks(chunk_samples).enumerate() {
                            if stop_bg.load(Ordering::Acquire) {
                                break;
                            }
                            if let Some((limit, ref msg)) = fail_after
                                && idx >= limit
                            {
                                on_error(msg.clone());
                                break;
                            }
                            on_frames(chunk);
                            if !pace.is_zero() {
                                thread::sleep(pace);
                            }
                        }
                        active_bg.store(false, Ordering::Release);
                        #[cfg(test)]
                        if let Some((sender, kind)) = done {
                            let _ = sender.send(kind);
                        }
                    })
                    .map_err(|e| AudioError::StreamOpenFailed(e.to_string()))?;

                Ok(Box::new(FakeCaptureStream {
                    format,
                    active,
                    stop_flag,
                    manual_tx: None,
                    worker: Some(worker),
                }))
            }
            FakeMode::Manual {
                sample_rate,
                channels,
                injector_slot,
            } => {
                let (tx, rx) = mpsc::channel::<FakeInjectionCommand>();
                *injector_slot.lock().expect("injector slot poisoned") = Some(tx.clone());
                let format = CaptureStreamFormat {
                    sample_rate: *sample_rate,
                    channels: *channels,
                    device,
                };
                let active_bg = Arc::clone(&active);
                let stop_bg = Arc::clone(&stop_flag);

                let worker = thread::Builder::new()
                    .name("ow-fake-manual".to_owned())
                    .spawn(move || {
                        while !stop_bg.load(Ordering::Acquire) {
                            match rx.recv_timeout(Duration::from_millis(20)) {
                                Ok(FakeInjectionCommand::Frames(frames)) => on_frames(&frames),
                                Ok(FakeInjectionCommand::Error(msg)) => {
                                    on_error(msg);
                                    break;
                                }
                                Ok(FakeInjectionCommand::Stop) => break,
                                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            }
                        }
                        // Dropping rx disconnects this stream. Do not clear the slot,
                        // which may already belong to the replacement microphone.
                        active_bg.store(false, Ordering::Release);
                    })
                    .map_err(|e| AudioError::StreamOpenFailed(e.to_string()))?;

                Ok(Box::new(FakeCaptureStream {
                    format,
                    active,
                    stop_flag,
                    manual_tx: Some(tx),
                    worker: Some(worker),
                }))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Cross-platform system-audio loopback seams (Linux PipeWire/PulseAudio & macOS)
// ---------------------------------------------------------------------------

/// Downmix interleaved loopback frames to `target_channels` (`1` = mono, `2` = stereo) using
/// ITU-R BS.775-3 coefficients when downmixing surround layouts (`3..=8` channels).
#[must_use]
pub fn downmix_loopback_frames_bs775(
    interleaved: &[f32],
    source_channels: u16,
    target_channels: u16,
) -> Vec<f32> {
    if source_channels == 0 || interleaved.is_empty() {
        return Vec::new();
    }
    match target_channels {
        1 => downmix_bs775_to_mono_f32(interleaved, source_channels),
        2 => downmix_bs775_to_stereo_f32(interleaved, source_channels),
        _ => {
            let ch = usize::from(source_channels);
            let usable = interleaved.len() - (interleaved.len() % ch);
            interleaved[..usable].to_vec()
        }
    }
}

/// Returns `true` if `name` identifies a Linux PipeWire/PulseAudio sink monitor source.
#[must_use]
pub fn is_linux_monitor_name(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.ends_with(LINUX_MONITOR_SUFFIX)
        || trimmed.to_ascii_lowercase().starts_with("monitor of ")
}

/// Linux audio server stack detected for loopback capture (`a25-meeting-capture-asr-diarize`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LinuxAudioServerKind {
    PipeWirePulse,
    PulseAudio,
    Unavailable,
    Unknown,
}

impl LinuxAudioServerKind {
    /// Human-readable host API label for [`AudioDevice::host_api`].
    #[must_use]
    pub const fn host_api_label(self) -> &'static str {
        match self {
            Self::PipeWirePulse => "PipeWire-Pulse",
            Self::PulseAudio => "PulseAudio",
            Self::Unavailable | Self::Unknown => "Linux Audio",
        }
    }
}

/// Diagnostic probe reason matching OpenWhisper's Linux system-audio capability contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinuxAudioProbeReason {
    Ready,
    AudioServerUnavailable,
    PipeWirePulseMissing,
    DefaultSinkMissing,
    PactlMissing,
    MonitorSourceMissing,
    MonitorOpenFailed,
    UnknownFailure,
}

impl LinuxAudioProbeReason {
    /// Stable diagnostic reason code string.
    #[must_use]
    pub const fn as_code(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::AudioServerUnavailable => "audio_server_unavailable",
            Self::PipeWirePulseMissing => "pipewire_pulse_missing",
            Self::DefaultSinkMissing => "default_sink_missing",
            Self::PactlMissing => "pactl_missing",
            Self::MonitorSourceMissing => "monitor_source_missing",
            Self::MonitorOpenFailed => "monitor_open_failed",
            Self::UnknownFailure => "unknown_failure",
        }
    }
}

/// Discovered Linux PipeWire/PulseAudio `.monitor` source metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinuxMonitorSource {
    /// Exact PulseAudio/PipeWire source name (e.g. `alsa_output.pci-...analog-stereo.monitor`).
    pub id: String,
    /// Human-readable description (e.g. `Monitor of Built-in Audio Analog Stereo`).
    pub name: String,
    /// Sink name this source monitors, when known.
    pub sink_name: Option<String>,
    /// Native channel count reported by the audio server (e.g. `2`, `6` for 5.1, `8` for 7.1).
    pub channels: u16,
    /// Native sample rate in Hz (e.g. `48_000`).
    pub sample_rate: u32,
    /// Whether this monitor belongs to the system's current default sink.
    pub is_default_sink_monitor: bool,
}

impl LinuxMonitorSource {
    /// Convert this monitor source into an [`AudioDevice`] with [`DeviceKind::Loopback`].
    #[must_use]
    pub fn to_audio_device(&self, server_kind: LinuxAudioServerKind) -> AudioDevice {
        AudioDevice {
            id: self.id.clone(),
            name: self.id.clone(),
            host_api: server_kind.host_api_label().to_owned(),
            kind: DeviceKind::Loopback,
            channels: self.channels.max(1),
            default_sample_rate: if self.sample_rate > 0 {
                self.sample_rate
            } else {
                48_000
            },
            is_default: self.is_default_sink_monitor,
            default_api: true,
            label: self.name.clone(),
        }
    }
}

/// Result of probing Linux PipeWire/PulseAudio system-audio loopback availability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinuxAudioCapability {
    pub ready: bool,
    pub reason: LinuxAudioProbeReason,
    pub server_kind: LinuxAudioServerKind,
    pub default_sink: Option<String>,
    pub monitor_source: Option<LinuxMonitorSource>,
    pub sources: Vec<LinuxMonitorSource>,
    pub detail: String,
}

/// Injectable probe trait for Linux PipeWire/PulseAudio loopback discovery.
pub trait LinuxLoopbackProbe: Send + Sync + std::fmt::Debug {
    /// Return raw `pactl info` output or an error description (`"pactl_missing"` if unavailable).
    fn pactl_info(&self) -> Result<String, String>;
    /// Return the default sink name (`pactl get-default-sink`), or `Ok(None)` if unset.
    fn default_sink(&self) -> Result<Option<String>, String>;
    /// Return raw `pactl list short sources` output.
    fn list_short_sources(&self) -> Result<String, String>;
    /// Optional raw `pactl list sources` output for rich descriptions and `Monitor of Sink:` proofs.
    fn list_detailed_sources(&self) -> Result<String, String> {
        Ok(String::new())
    }
}

/// Real Linux loopback probe backed by `pactl` (works with both `pipewire-pulse` and `pulseaudio`).
#[derive(Debug, Default)]
pub struct PactlLinuxLoopbackProbe;

impl PactlLinuxLoopbackProbe {
    fn run_pactl(args: &[&str]) -> Result<String, String> {
        let mut command = Command::new("pactl");
        command.args(args).env("LC_ALL", "C");
        // A cold probe can require four invocations. Leave headroom within
        // the desktop preflight timeout and also bound device enumeration.
        let output = Self::run_probe(&mut command, Duration::from_millis(1800)).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                "pactl_missing".to_owned()
            } else {
                err.to_string()
            }
        })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(if stderr.is_empty() {
                format!("pactl {:?} exited with {}", args, output.status)
            } else {
                stderr
            });
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn run_probe(
        command: &mut Command,
        timeout: Duration,
    ) -> std::io::Result<std::process::Output> {
        fn read_pipe(mut pipe: impl Read) -> std::io::Result<Vec<u8>> {
            let mut bytes = Vec::new();
            pipe.read_to_end(&mut bytes)?;
            Ok(bytes)
        }
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        // A detailed source listing can fill a pipe before pactl exits.
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        thread::scope(|scope| {
            let out = scope.spawn(|| read_pipe(stdout));
            let err = scope.spawn(|| read_pipe(stderr));
            let start = std::time::Instant::now();
            let failure = loop {
                if start.elapsed() >= timeout {
                    break std::io::Error::new(std::io::ErrorKind::TimedOut, "pactl timed out");
                }
                match child.try_wait() {
                    Ok(Some(status)) => {
                        return Ok(std::process::Output {
                            status,
                            stdout: out
                                .join()
                                .map_err(|_| std::io::Error::other("pactl stdout"))??,
                            stderr: err
                                .join()
                                .map_err(|_| std::io::Error::other("pactl stderr"))??,
                        });
                    }
                    Ok(None) => thread::sleep(Duration::from_millis(10)),
                    Err(error) => break error,
                }
            };
            let _ = child.kill();
            let _ = child.wait();
            Err(failure)
        })
    }
}

impl LinuxLoopbackProbe for PactlLinuxLoopbackProbe {
    fn pactl_info(&self) -> Result<String, String> {
        Self::run_pactl(&["info"])
    }

    fn default_sink(&self) -> Result<Option<String>, String> {
        let raw = Self::run_pactl(&["get-default-sink"])?;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "@DEFAULT_SINK@" {
            Ok(None)
        } else {
            Ok(Some(trimmed.to_owned()))
        }
    }

    fn list_short_sources(&self) -> Result<String, String> {
        Self::run_pactl(&["list", "short", "sources"])
    }

    fn list_detailed_sources(&self) -> Result<String, String> {
        Self::run_pactl(&["list", "sources"])
    }
}

/// Deterministic in-memory [`LinuxLoopbackProbe`] for unit tests.
#[derive(Debug, Clone)]
pub struct FakeLinuxLoopbackProbe {
    pub info: Result<String, String>,
    pub default_sink: Result<Option<String>, String>,
    pub short_sources: Result<String, String>,
    pub detailed_sources: Result<String, String>,
}

impl Default for FakeLinuxLoopbackProbe {
    fn default() -> Self {
        Self {
            info: Ok("Server Name: PulseAudio (on PipeWire 1.2.3)\n".to_owned()),
            default_sink: Ok(Some(
                "alsa_output.pci-0000_00_1f.3.analog-stereo".to_owned(),
            )),
            short_sources: Ok(
                "42\talsa_output.pci-0000_00_1f.3.analog-stereo.monitor\tPipeWire\tfloat32le 2ch 48000Hz\tRUNNING\n\
                 43\talsa_input.pci-0000_00_1f.3.analog-stereo\tPipeWire\ts16le 1ch 48000Hz\tIDLE\n"
                    .to_owned(),
            ),
            detailed_sources: Ok(String::new()),
        }
    }
}

impl LinuxLoopbackProbe for FakeLinuxLoopbackProbe {
    fn pactl_info(&self) -> Result<String, String> {
        self.info.clone()
    }

    fn default_sink(&self) -> Result<Option<String>, String> {
        self.default_sink.clone()
    }

    fn list_short_sources(&self) -> Result<String, String> {
        self.short_sources.clone()
    }

    fn list_detailed_sources(&self) -> Result<String, String> {
        self.detailed_sources.clone()
    }
}

/// Detect the Linux audio server kind from `pactl info` stdout.
#[must_use]
pub fn parse_pactl_server_kind(info_output: &str) -> LinuxAudioServerKind {
    for line in info_output.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("server name:") {
            if rest.contains("pipewire") {
                return LinuxAudioServerKind::PipeWirePulse;
            }
            if rest.contains("pulseaudio") {
                return LinuxAudioServerKind::PulseAudio;
            }
            return LinuxAudioServerKind::Unknown;
        }
    }
    LinuxAudioServerKind::Unknown
}

fn parse_sample_spec(spec: &str) -> (u16, u32) {
    let mut channels = 2u16;
    let mut sample_rate = 48_000u32;
    for token in spec.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        if let Some(ch) = lower.strip_suffix("ch")
            && let Ok(parsed) = ch.parse::<u16>()
            && parsed > 0
        {
            channels = parsed;
        } else if let Some(hz) = lower.strip_suffix("hz")
            && let Ok(parsed) = hz.parse::<u32>()
            && parsed > 0
        {
            sample_rate = parsed;
        }
    }
    (channels, sample_rate)
}

/// Parse `pactl list short sources` output into verified `.monitor` [`LinuxMonitorSource`]s.
///
/// Regular microphone input sources are strictly excluded.
#[must_use]
pub fn parse_pactl_short_sources(
    output: &str,
    default_sink: Option<&str>,
) -> Vec<LinuxMonitorSource> {
    let expected_default = default_sink
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("{s}{LINUX_MONITOR_SUFFIX}"));
    let mut out = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('\t').collect();
        let (name, spec) = if cols.len() >= 4 {
            (cols[1].trim(), cols[3].trim())
        } else {
            let parts: Vec<&str> = trimmed.split_whitespace().collect();
            if parts.len() < 2 {
                continue;
            }
            (parts[1], trimmed)
        };
        if !name.ends_with(LINUX_MONITOR_SUFFIX) {
            continue;
        }
        let sink_name = name
            .strip_suffix(LINUX_MONITOR_SUFFIX)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let (channels, sample_rate) = parse_sample_spec(spec);
        let is_default_sink_monitor = expected_default.as_deref() == Some(name);
        let display = sink_name
            .as_deref()
            .map(|s| format!("Monitor of {s}"))
            .unwrap_or_else(|| name.to_owned());
        out.push(LinuxMonitorSource {
            id: name.to_owned(),
            name: display,
            sink_name,
            channels,
            sample_rate,
            is_default_sink_monitor,
        });
    }
    out
}

/// Parse `pactl list sources` output into verified `.monitor` [`LinuxMonitorSource`]s,
/// preserving human-readable descriptions and `Monitor of Sink:` proofs.
#[must_use]
pub fn parse_pactl_detailed_sources(
    output: &str,
    default_sink: Option<&str>,
) -> Vec<LinuxMonitorSource> {
    let default_sink_clean = default_sink.map(str::trim).filter(|s| !s.is_empty());
    let mut out = Vec::new();

    let mut cur_name: Option<String> = None;
    let mut cur_desc: Option<String> = None;
    let mut cur_monitor_of: Option<String> = None;
    let mut cur_spec = String::new();

    let flush = |out: &mut Vec<LinuxMonitorSource>,
                 cur_name: &mut Option<String>,
                 cur_desc: &mut Option<String>,
                 cur_monitor_of: &mut Option<String>,
                 cur_spec: &mut String| {
        let Some(id) = cur_name.take() else {
            cur_desc.take();
            cur_monitor_of.take();
            cur_spec.clear();
            return;
        };
        let monitor_of = cur_monitor_of
            .take()
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("n/a"));
        let is_monitor = id.ends_with(LINUX_MONITOR_SUFFIX) || monitor_of.is_some();
        if !is_monitor {
            cur_desc.take();
            cur_spec.clear();
            return;
        }
        let sink_name = monitor_of.or_else(|| {
            id.strip_suffix(LINUX_MONITOR_SUFFIX)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });
        let (channels, sample_rate) = parse_sample_spec(cur_spec);
        let is_default_sink_monitor = default_sink_clean.is_some_and(|def| {
            id == format!("{def}{LINUX_MONITOR_SUFFIX}") || sink_name.as_deref() == Some(def)
        });
        let desc = cur_desc
            .take()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                sink_name
                    .as_deref()
                    .map(|s| format!("Monitor of {s}"))
                    .unwrap_or_else(|| id.clone())
            });
        cur_spec.clear();
        out.push(LinuxMonitorSource {
            id,
            name: desc,
            sink_name,
            channels,
            sample_rate,
            is_default_sink_monitor,
        });
    };

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("Source #") {
            flush(
                &mut out,
                &mut cur_name,
                &mut cur_desc,
                &mut cur_monitor_of,
                &mut cur_spec,
            );
        } else if let Some(val) = trimmed.strip_prefix("Name:") {
            cur_name = Some(val.trim().to_owned());
        } else if let Some(val) = trimmed.strip_prefix("Description:") {
            cur_desc = Some(val.trim().to_owned());
        } else if let Some(val) = trimmed.strip_prefix("Monitor of Sink:") {
            cur_monitor_of = Some(val.trim().to_owned());
        } else if let Some(val) = trimmed.strip_prefix("Sample Specification:") {
            cur_spec = val.trim().to_owned();
        }
    }
    flush(
        &mut out,
        &mut cur_name,
        &mut cur_desc,
        &mut cur_monitor_of,
        &mut cur_spec,
    );

    out
}

/// Select the best verified Linux `.monitor` source from enumerated sources.
///
/// - Never fabricates `<default_sink>.monitor` without source-list evidence.
/// - Refuses any `requested_id` that is not a verified monitor source.
/// - Prefers `<default_sink>.monitor`, then any monitor of `default_sink`, then first monitor.
#[must_use]
pub fn select_linux_monitor_source(
    sources: &[LinuxMonitorSource],
    default_sink: Option<&str>,
    requested_id: Option<&str>,
) -> Option<LinuxMonitorSource> {
    if let Some(req) = requested_id.map(str::trim).filter(|s| !s.is_empty()) {
        return sources
            .iter()
            .find(|s| s.id == req || s.name == req)
            .cloned();
    }

    if let Some(def) = default_sink.map(str::trim).filter(|s| !s.is_empty()) {
        let exact = format!("{def}{LINUX_MONITOR_SUFFIX}");
        if let Some(found) = sources.iter().find(|s| s.id == exact) {
            return Some(found.clone());
        }
        if let Some(found) = sources.iter().find(|s| s.sink_name.as_deref() == Some(def)) {
            return Some(found.clone());
        }
    }

    sources
        .iter()
        .find(|s| s.is_default_sink_monitor)
        .or_else(|| sources.first())
        .cloned()
}

/// Probe Linux PipeWire/PulseAudio loopback readiness using an injected [`LinuxLoopbackProbe`].
#[must_use]
pub fn probe_linux_loopback_with(probe: &dyn LinuxLoopbackProbe) -> LinuxAudioCapability {
    let info_out = match probe.pactl_info() {
        Ok(out) => out,
        Err(err) if err == "pactl_missing" => {
            return LinuxAudioCapability {
                ready: false,
                reason: LinuxAudioProbeReason::PactlMissing,
                server_kind: LinuxAudioServerKind::Unavailable,
                default_sink: None,
                monitor_source: None,
                sources: Vec::new(),
                detail: "pactl was not found; install pulseaudio-utils or pipewire-pulse to enumerate system-audio monitors.".to_owned(),
            };
        }
        Err(err) => {
            let reason = if err.to_ascii_lowercase().contains("connection refused")
                || err.to_ascii_lowercase().contains("connection failure")
            {
                LinuxAudioProbeReason::AudioServerUnavailable
            } else {
                LinuxAudioProbeReason::PipeWirePulseMissing
            };
            return LinuxAudioCapability {
                ready: false,
                reason,
                server_kind: LinuxAudioServerKind::Unavailable,
                default_sink: None,
                monitor_source: None,
                sources: Vec::new(),
                detail: err,
            };
        }
    };

    let server_kind = parse_pactl_server_kind(&info_out);
    let default_sink = probe.default_sink().unwrap_or_default();

    let detailed = probe
        .list_detailed_sources()
        .map(|s| parse_pactl_detailed_sources(&s, default_sink.as_deref()))
        .unwrap_or_default();
    let mut sources = if !detailed.is_empty() {
        detailed
    } else {
        match probe.list_short_sources() {
            Ok(short) => parse_pactl_short_sources(&short, default_sink.as_deref()),
            Err(err) => {
                return LinuxAudioCapability {
                    ready: false,
                    reason: LinuxAudioProbeReason::AudioServerUnavailable,
                    server_kind,
                    default_sink,
                    monitor_source: None,
                    sources: Vec::new(),
                    detail: err,
                };
            }
        }
    };

    // Sort default sink monitor first, then alphabetically by id for deterministic ordering.
    sources.sort_by(|a, b| {
        b.is_default_sink_monitor
            .cmp(&a.is_default_sink_monitor)
            .then_with(|| a.id.cmp(&b.id))
    });

    let selected = select_linux_monitor_source(&sources, default_sink.as_deref(), None);
    match selected {
        Some(monitor) => LinuxAudioCapability {
            ready: true,
            reason: LinuxAudioProbeReason::Ready,
            server_kind,
            default_sink,
            monitor_source: Some(monitor),
            sources,
            detail: String::new(),
        },
        None => {
            let reason = if default_sink.is_none() {
                LinuxAudioProbeReason::DefaultSinkMissing
            } else {
                LinuxAudioProbeReason::MonitorSourceMissing
            };
            LinuxAudioCapability {
                ready: false,
                reason,
                server_kind,
                default_sink,
                monitor_source: None,
                sources,
                detail:
                    "No PipeWire/PulseAudio .monitor source is available for system-audio capture."
                        .to_owned(),
            }
        }
    }
}

/// Probe Linux PipeWire/PulseAudio loopback readiness on the local machine via `pactl`.
#[must_use]
pub fn probe_linux_loopback() -> LinuxAudioCapability {
    probe_linux_loopback_with(&PactlLinuxLoopbackProbe)
}

/// System Audio Recording Only, ScreenCaptureKit, or a CoreAudio virtual device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MacOsLoopbackBackendKind {
    CoreAudioProcessTap,
    ScreenCaptureKit,
    CoreAudioVirtual,
    Unavailable,
}

/// Result of probing macOS system-audio loopback capability (preflight-only; never prompts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacOsLoopbackCapability {
    pub ready: bool,
    pub screen_recording_granted: bool,
    pub backend_kind: MacOsLoopbackBackendKind,
    pub device: Option<AudioDevice>,
    pub detail: String,
}

/// Returns `true` if `name` matches a known macOS CoreAudio virtual loopback driver
/// (BlackHole, Rogue Amoeba Loopback, Soundflower).
#[must_use]
pub fn is_macos_virtual_loopback_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.contains("blackhole")
        || lower.contains("loopback audio")
        || lower.contains("soundflower")
        || lower.contains("existential audio")
}

/// Injectable probe trait for macOS ScreenCaptureKit / CoreAudio loopback discovery.
pub trait MacOsLoopbackProbe: Send + Sync + std::fmt::Debug {
    /// OS and API capability only. Creating a tap can prompt for audio access.
    fn process_tap_available(&self) -> bool {
        false
    }
    /// Non-prompting Screen Recording permission preflight (`CGPreflightScreenCaptureAccess`).
    fn screen_recording_preflight(&self) -> bool;
    /// macOS major version (e.g. `13`, `14`, `15`), or `None` if unavailable.
    fn macos_major_version(&self) -> Option<u32>;
    /// CoreAudio virtual loopback devices discovered on the host (BlackHole, Loopback, etc.).
    fn virtual_loopback_devices(&self) -> Vec<AudioDevice>;
}

/// Parse the macOS major version number from `sw_vers -productVersion` output (e.g. `"14.5"` -> `Some(14)`).
#[must_use]
pub fn parse_macos_major_version(product_version: &str) -> Option<u32> {
    let first = product_version.trim().split('.').next()?;
    if first.is_empty() || !first.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    first.parse().ok()
}

#[cfg(any(target_os = "macos", test))]
fn supports_process_tap(version: &str) -> bool {
    let Some(major) = parse_macos_major_version(version) else {
        return false;
    };
    let minor = version
        .trim()
        .split('.')
        .nth(1)
        .unwrap_or("0")
        .parse::<u32>();
    minor.is_ok_and(|minor| (major, minor) >= (14, 2))
}

#[cfg(target_os = "macos")]
fn macos_version() -> &'static str {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION.get_or_init(|| {
        Command::new("/usr/bin/sw_vers")
            .arg("-productVersion")
            .output()
            .ok()
            .filter(|r| r.status.success())
            .and_then(|r| String::from_utf8(r.stdout).ok())
            .unwrap_or_default()
    })
}

/// Safe default macOS loopback probe that never triggers a Screen Recording consent prompt.
#[derive(Debug, Default)]
pub struct DefaultMacOsLoopbackProbe;

impl MacOsLoopbackProbe for DefaultMacOsLoopbackProbe {
    #[cfg(target_os = "macos")]
    fn process_tap_available(&self) -> bool {
        supports_process_tap(macos_version()) && crate::macos::tap_available()
    }

    #[cfg_attr(target_os = "macos", allow(unsafe_code))]
    fn screen_recording_preflight(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            #[link(name = "CoreGraphics", kind = "framework")]
            unsafe extern "C" {
                fn CGPreflightScreenCaptureAccess() -> bool;
            }
            // SAFETY: `CGPreflightScreenCaptureAccess` is a thread-safe CoreGraphics C API
            // taking no parameters that returns the current Screen Recording permission state
            // without prompting the user.
            unsafe { CGPreflightScreenCaptureAccess() }
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn macos_major_version(&self) -> Option<u32> {
        #[cfg(target_os = "macos")]
        {
            parse_macos_major_version(macos_version())
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    fn virtual_loopback_devices(&self) -> Vec<AudioDevice> {
        if !cfg!(target_os = "macos") {
            return Vec::new();
        }
        let host = cpal::default_host();
        let host_api = host.id().name();
        let Ok(devices) = host.input_devices() else {
            return Vec::new();
        };
        devices
            .enumerate()
            .filter_map(|(idx, dev)| {
                let name = dev.name().ok()?;
                if !is_macos_virtual_loopback_name(&name) {
                    return None;
                }
                let (channels, sample_rate) = match dev.default_input_config() {
                    Ok(cfg) => (cfg.channels(), cfg.sample_rate().0),
                    Err(_) => (2, 48_000),
                };
                Some(AudioDevice {
                    id: format!("loopback:{host_api}:{idx}:{name}"),
                    name,
                    host_api: host_api.to_owned(),
                    kind: DeviceKind::Loopback,
                    channels,
                    default_sample_rate: sample_rate,
                    is_default: idx == 0,
                    default_api: true,
                    label: String::new(),
                })
            })
            .collect()
    }
}

/// Deterministic in-memory [`MacOsLoopbackProbe`] for unit tests.
#[derive(Debug, Clone, Default)]
pub struct FakeMacOsLoopbackProbe {
    pub screen_recording_granted: bool,
    pub macos_major_version: Option<u32>,
    pub virtual_devices: Vec<AudioDevice>,
}

impl MacOsLoopbackProbe for FakeMacOsLoopbackProbe {
    fn screen_recording_preflight(&self) -> bool {
        self.screen_recording_granted
    }

    fn macos_major_version(&self) -> Option<u32> {
        self.macos_major_version
    }

    fn virtual_loopback_devices(&self) -> Vec<AudioDevice> {
        self.virtual_devices.clone()
    }
}

/// Capability check only. Never displays a permission prompt.
#[must_use]
pub fn probe_macos_loopback() -> MacOsLoopbackCapability {
    probe_macos_loopback_with(&DefaultMacOsLoopbackProbe)
}

/// Request Screen Recording permission on explicit user action only.
/// Call from the macOS UI thread, never from device discovery or the watchdog.
#[cfg_attr(target_os = "macos", allow(unsafe_code))]
#[must_use]
pub fn request_screen_audio_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGRequestScreenCaptureAccess() -> bool;
        }
        if DefaultMacOsLoopbackProbe
            .macos_major_version()
            .is_none_or(|v| v < 13)
        {
            return false;
        }
        // SAFETY: CoreGraphics has a parameter-free permission request on macOS 10.15+.
        unsafe { CGRequestScreenCaptureAccess() }
    }
    #[cfg(not(target_os = "macos"))]
    false
}

/// Probe macOS system-audio loopback availability using an injected [`MacOsLoopbackProbe`].
#[must_use]
pub fn probe_macos_loopback_with(probe: &dyn MacOsLoopbackProbe) -> MacOsLoopbackCapability {
    let granted = probe.screen_recording_preflight();
    let supports_sck = probe.macos_major_version().is_some_and(|v| v >= 13);

    let tap = probe.process_tap_available();
    if tap || (supports_sck && granted) {
        return MacOsLoopbackCapability {
            ready: true,
            screen_recording_granted: granted,
            backend_kind: if tap {
                MacOsLoopbackBackendKind::CoreAudioProcessTap
            } else {
                MacOsLoopbackBackendKind::ScreenCaptureKit
            },
            device: Some(macos_mix_device(tap, true)),
            detail: String::new(),
        };
    }

    let virtuals = probe.virtual_loopback_devices();
    if let Some(first) = virtuals.into_iter().next() {
        return MacOsLoopbackCapability {
            ready: true,
            screen_recording_granted: granted,
            backend_kind: MacOsLoopbackBackendKind::CoreAudioVirtual,
            device: Some(first),
            detail: String::new(),
        };
    }

    let detail = if supports_sck && !granted {
        "Screen Recording permission is required for ScreenCaptureKit system-audio capture (or install a CoreAudio virtual loopback device such as BlackHole)."
    } else {
        "macOS system-audio loopback requires macOS 13+ ScreenCaptureKit with Screen Recording permission or a CoreAudio virtual loopback device (e.g. BlackHole)."
    };
    MacOsLoopbackCapability {
        ready: false,
        screen_recording_granted: granted,
        backend_kind: MacOsLoopbackBackendKind::Unavailable,
        device: None,
        detail: detail.to_owned(),
    }
}

fn macos_mix_device(tap: bool, is_default: bool) -> AudioDevice {
    let (id, api, channels) = if tap {
        (CORE_AUDIO_TAP_DEVICE_ID, "Core Audio Process Tap", 1)
    } else {
        (SCREENCAPTUREKIT_DEVICE_ID, "ScreenCaptureKit", 2)
    };
    AudioDevice {
        id: id.to_owned(),
        name: format!("System Audio ({api})"),
        host_api: api.to_owned(),
        kind: DeviceKind::Loopback,
        channels,
        default_sample_rate: 48_000,
        is_default,
        default_api: true,
        label: "System Audio".to_owned(),
    }
}

/// Injectable capture-stream opener seam for platform loopback sources (Linux PulseAudio monitor,
/// macOS ScreenCaptureKit, or deterministic test fakes).
pub trait LoopbackStreamOpener: Send + Sync + std::fmt::Debug {
    fn open_loopback(
        &self,
        device: &AudioDevice,
        config: &StreamConfig,
        on_frames: FrameCallback,
        on_error: StreamErrorCallback,
    ) -> AudioResult<Box<dyn CaptureStream>>;

    fn open_timed_loopback(
        &self,
        device: &AudioDevice,
        config: &StreamConfig,
        _include_app_audio: bool,
        on_frames: TimedFrameCallback,
        on_error: StreamErrorCallback,
    ) -> AudioResult<Box<dyn CaptureStream>> {
        self.open_loopback(device, config, delivery_time(on_frames), on_error)
    }
}

/// Keep construction private. Only linux_capture_device supplies verified
/// monitor identities, including custom names with Monitor of Sink proofs.
#[cfg(not(target_os = "macos"))]
#[derive(Debug)]
struct PulseLoopbackOpener;

#[cfg(not(target_os = "macos"))]
impl LoopbackStreamOpener for PulseLoopbackOpener {
    fn open_loopback(
        &self,
        device: &AudioDevice,
        config: &StreamConfig,
        mut on_frames: FrameCallback,
        on_error: StreamErrorCallback,
    ) -> AudioResult<Box<dyn CaptureStream>> {
        self.open_timed_loopback(
            device,
            config,
            false,
            Box::new(move |_, frames| on_frames(frames)),
            on_error,
        )
    }

    fn open_timed_loopback(
        &self,
        device: &AudioDevice,
        config: &StreamConfig,
        _include_app_audio: bool,
        on_frames: TimedFrameCallback,
        on_error: StreamErrorCallback,
    ) -> AudioResult<Box<dyn CaptureStream>> {
        #[cfg(target_os = "linux")]
        {
            crate::pulse::open(device, config, on_frames, on_error)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (device, config, on_frames, on_error);
            Err(AudioError::BackendUnavailable(
                "PulseAudio capture requires Linux.".into(),
            ))
        }
    }
}

/// macOS system mix. Virtual input devices continue through CPAL.
#[derive(Debug, Default)]
pub struct MacOsLoopbackOpener;

impl LoopbackStreamOpener for MacOsLoopbackOpener {
    fn open_loopback(
        &self,
        device: &AudioDevice,
        config: &StreamConfig,
        mut on_frames: FrameCallback,
        on_error: StreamErrorCallback,
    ) -> AudioResult<Box<dyn CaptureStream>> {
        self.open_timed_loopback(
            device,
            config,
            false,
            Box::new(move |_, data| on_frames(data)),
            on_error,
        )
    }

    fn open_timed_loopback(
        &self,
        device: &AudioDevice,
        config: &StreamConfig,
        include_app_audio: bool,
        on_frames: TimedFrameCallback,
        on_error: StreamErrorCallback,
    ) -> AudioResult<Box<dyn CaptureStream>> {
        if !macos_native_mix(&device.id) || config.kind != DeviceKind::Loopback {
            return Err(AudioError::DeviceNotFound(device.id.clone()));
        }
        #[cfg(target_os = "macos")]
        {
            crate::macos::open(
                device,
                config.preferred_channels,
                include_app_audio,
                on_frames,
                on_error,
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (include_app_audio, on_frames, on_error);
            Err(AudioError::BackendUnavailable(
                "ScreenCaptureKit requires macOS 13 or later.".into(),
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// Real CpalAudioBackend (Windows WASAPI mic + loopback, Linux PipeWire/PulseAudio, macOS)
// ---------------------------------------------------------------------------

/// Real hardware [`AudioBackend`] powered by `cpal` (Windows WASAPI mic + loopback,
/// macOS CoreAudio + ScreenCaptureKit seam, Linux ALSA + PipeWire/PulseAudio `.monitor` seam).
///
/// Owns each `cpal::Stream` on a dedicated control thread so [`CaptureStream`]
/// remains `Send` with zero `unsafe` code.
#[derive(Debug)]
pub struct CpalAudioBackend {
    linux_probe: Arc<dyn LinuxLoopbackProbe>,
    macos_probe: Arc<dyn MacOsLoopbackProbe>,
    loopback_opener: Arc<dyn LoopbackStreamOpener>,
}

impl Default for CpalAudioBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl CpalAudioBackend {
    #[must_use]
    pub fn new() -> Self {
        #[cfg(target_os = "macos")]
        let loopback_opener: Arc<dyn LoopbackStreamOpener> = Arc::new(MacOsLoopbackOpener);
        #[cfg(not(target_os = "macos"))]
        let loopback_opener: Arc<dyn LoopbackStreamOpener> = Arc::new(PulseLoopbackOpener);
        Self {
            linux_probe: Arc::new(PactlLinuxLoopbackProbe),
            macos_probe: Arc::new(DefaultMacOsLoopbackProbe),
            loopback_opener,
        }
    }

    /// Construct a [`CpalAudioBackend`] with injected Linux loopback probe and opener
    /// for deterministic unit testing without touching real audio hardware.
    #[must_use]
    pub fn with_linux_loopback(
        linux_probe: Arc<dyn LinuxLoopbackProbe>,
        loopback_opener: Arc<dyn LoopbackStreamOpener>,
    ) -> Self {
        Self {
            linux_probe,
            macos_probe: Arc::new(DefaultMacOsLoopbackProbe),
            loopback_opener,
        }
    }

    /// Construct a [`CpalAudioBackend`] with injected macOS loopback probe and opener
    /// for deterministic unit testing without touching real audio hardware.
    #[must_use]
    pub fn with_macos_loopback(
        macos_probe: Arc<dyn MacOsLoopbackProbe>,
        loopback_opener: Arc<dyn LoopbackStreamOpener>,
    ) -> Self {
        Self {
            linux_probe: Arc::new(PactlLinuxLoopbackProbe),
            macos_probe,
            loopback_opener,
        }
    }

    /// Probe Linux PipeWire/PulseAudio loopback capability using this backend's probe.
    #[must_use]
    pub fn probe_linux_loopback(&self) -> LinuxAudioCapability {
        probe_linux_loopback_with(self.linux_probe.as_ref())
    }

    /// Probe macOS ScreenCaptureKit / CoreAudio loopback capability using this backend's probe.
    #[must_use]
    pub fn probe_macos_loopback(&self) -> MacOsLoopbackCapability {
        probe_macos_loopback_with(self.macos_probe.as_ref())
    }

    fn linux_capture_device(&self, config: &StreamConfig) -> AudioResult<AudioDevice> {
        let cap = self.probe_linux_loopback();
        if !cap.ready {
            return Err(AudioError::BackendUnavailable(format!(
                "Linux system-audio loopback unavailable ({}): {}",
                cap.reason.as_code(),
                cap.detail
            )));
        }
        let selected = select_linux_monitor_source(
            &cap.sources,
            cap.default_sink.as_deref(),
            config.device_id.as_deref(),
        )
        .ok_or_else(|| {
            AudioError::DeviceNotFound(
                config
                    .device_id
                    .clone()
                    .unwrap_or_else(|| "No Linux .monitor loopback source available".to_owned()),
            )
        })?;
        Ok(selected.to_audio_device(cap.server_kind))
    }

    fn list_linux_loopback_devices(&self) -> Vec<AudioDevice> {
        let cap = self.probe_linux_loopback();
        cap.sources
            .iter()
            .map(|src| src.to_audio_device(cap.server_kind))
            .collect()
    }

    fn list_macos_loopback_devices(&self) -> Vec<AudioDevice> {
        let cap = self.probe_macos_loopback();
        let mut devices = Vec::new();
        if let Some(dev) = cap.device {
            devices.push(dev);
        }
        if cap.backend_kind == MacOsLoopbackBackendKind::CoreAudioProcessTap
            && cap.screen_recording_granted
        {
            devices.push(macos_mix_device(false, false));
        }
        for mut virt in self.macos_probe.virtual_loopback_devices() {
            if !devices.iter().any(|existing| existing.id == virt.id) {
                virt.is_default = devices.is_empty();
                devices.push(virt);
            }
        }
        devices
    }
}

struct CpalCaptureStream {
    format: CaptureStreamFormat,
    active: Arc<AtomicBool>,
    stop_tx: Option<mpsc::Sender<()>>,
    owner_thread: Option<JoinHandle<()>>,
}

impl CaptureStream for CpalCaptureStream {
    fn format(&self) -> &CaptureStreamFormat {
        &self.format
    }

    fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    fn stop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.owner_thread.take() {
            let _ = handle.join();
        }
        self.active.store(false, Ordering::Release);
    }
}

impl Drop for CpalCaptureStream {
    fn drop(&mut self) {
        self.stop();
    }
}

fn cpal_device_to_info(
    device: &cpal::Device,
    index: usize,
    host_api: &str,
    kind: DeviceKind,
    default_name: Option<&str>,
) -> Option<AudioDevice> {
    let name = device.name().ok()?;
    let (channels, sample_rate) = match kind {
        DeviceKind::Input => {
            if name.contains(LOOPBACK_MARKER) || is_linux_monitor_name(&name) {
                return None;
            }
            match device.default_input_config() {
                Ok(cfg) => (cfg.channels(), cfg.sample_rate().0),
                Err(_) => (1, DEFAULT_CAPTURE_SAMPLE_RATE_HZ),
            }
        }
        DeviceKind::Loopback => match device.default_output_config() {
            Ok(cfg) => (cfg.channels(), cfg.sample_rate().0),
            Err(_) => (2, 48_000),
        },
    };
    let is_default = default_name.is_some_and(|def| def == name);
    let prefix = match kind {
        DeviceKind::Input => "input",
        DeviceKind::Loopback => "loopback",
    };
    Some(AudioDevice {
        id: format!("{prefix}:{host_api}:{index}:{name}"),
        name,
        host_api: host_api.to_owned(),
        kind,
        channels,
        default_sample_rate: sample_rate,
        is_default,
        default_api: true,
        label: String::new(),
    })
}

fn select_cpal_config(
    device: &cpal::Device,
    kind: DeviceKind,
    preferred_rate: Option<u32>,
    preferred_channels: Option<u16>,
) -> AudioResult<cpal::SupportedStreamConfig> {
    let default_cfg = match kind {
        DeviceKind::Input => device.default_input_config(),
        DeviceKind::Loopback => device.default_output_config(),
    }
    .map_err(|e| AudioError::StreamOpenFailed(format!("failed to query default config: {e}")))?;

    // For WASAPI loopback, using the endpoint's shared-mode mix format avoids format mismatch errors.
    if kind == DeviceKind::Loopback {
        return Ok(default_cfg);
    }

    if let (Some(want_rate), Ok(mut ranges)) = (preferred_rate, device.supported_input_configs()) {
        let want_ch = preferred_channels.unwrap_or(default_cfg.channels());
        if let Some(range) = ranges.find(|r| {
            r.channels() == want_ch
                && r.min_sample_rate().0 <= want_rate
                && r.max_sample_rate().0 >= want_rate
        }) {
            return Ok(range.with_sample_rate(cpal::SampleRate(want_rate)));
        }
    }

    Ok(default_cfg)
}

fn build_cpal_stream_for_format(
    device: &cpal::Device,
    supported: &cpal::SupportedStreamConfig,
    on_frames: FrameCallback,
    on_error: StreamErrorCallback,
) -> AudioResult<cpal::Stream> {
    let config: cpal::StreamConfig = supported.clone().into();
    let on_frames = Arc::new(Mutex::new(on_frames));
    let on_error = Arc::new(Mutex::new(on_error));

    let err_cb = {
        let on_error = Arc::clone(&on_error);
        move |err: cpal::StreamError| {
            if let Ok(mut cb) = on_error.lock() {
                cb(err.to_string());
            }
        }
    };

    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => {
            let on_frames = Arc::clone(&on_frames);
            device.build_input_stream(
                &config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                    if let Ok(mut cb) = on_frames.lock() {
                        cb(data);
                    }
                },
                err_cb,
                None,
            )
        }
        cpal::SampleFormat::I16 => {
            let on_frames = Arc::clone(&on_frames);
            let mut scratch = Vec::new();
            device.build_input_stream(
                &config,
                move |data: &[i16], _: &cpal::InputCallbackInfo| {
                    scratch.clear();
                    scratch.extend(data.iter().map(|&s| f32::from(s) / 32_768.0));
                    if let Ok(mut cb) = on_frames.lock() {
                        cb(&scratch);
                    }
                },
                err_cb,
                None,
            )
        }
        cpal::SampleFormat::U16 => {
            let on_frames = Arc::clone(&on_frames);
            let mut scratch = Vec::new();
            device.build_input_stream(
                &config,
                move |data: &[u16], _: &cpal::InputCallbackInfo| {
                    scratch.clear();
                    scratch.extend(data.iter().map(|&s| (f32::from(s) - 32_768.0) / 32_768.0));
                    if let Ok(mut cb) = on_frames.lock() {
                        cb(&scratch);
                    }
                },
                err_cb,
                None,
            )
        }
        cpal::SampleFormat::I32 => {
            let on_frames = Arc::clone(&on_frames);
            let mut scratch = Vec::new();
            device.build_input_stream(
                &config,
                move |data: &[i32], _: &cpal::InputCallbackInfo| {
                    scratch.clear();
                    scratch.extend(data.iter().map(|&s| (s as f64 / 2_147_483_648.0) as f32));
                    if let Ok(mut cb) = on_frames.lock() {
                        cb(&scratch);
                    }
                },
                err_cb,
                None,
            )
        }
        cpal::SampleFormat::U8 => {
            let on_frames = Arc::clone(&on_frames);
            let mut scratch = Vec::new();
            device.build_input_stream(
                &config,
                move |data: &[u8], _: &cpal::InputCallbackInfo| {
                    scratch.clear();
                    scratch.extend(data.iter().map(|&s| (f32::from(s) - 128.0) / 128.0));
                    if let Ok(mut cb) = on_frames.lock() {
                        cb(&scratch);
                    }
                },
                err_cb,
                None,
            )
        }
        other => {
            return Err(AudioError::InvalidFormat(format!(
                "unsupported cpal sample format: {other:?}"
            )));
        }
    }
    .map_err(|e| AudioError::StreamOpenFailed(e.to_string()))?;

    stream
        .play()
        .map_err(|e| AudioError::StreamOpenFailed(e.to_string()))?;
    Ok(stream)
}

/// Wrap a loopback frame callback with ITU-R BS.775-3 surround downmix whenever
/// `source_channels` differs from the resolved target channels (`preferred_channels` in `{1, 2}`,
/// or `2` when capturing >2 surround channels such as 5.1/7.1, per `a25-loopback-surround-mix`).
pub fn wrap_loopback_downmix_callback(
    source_channels: u16,
    preferred_channels: Option<u16>,
    on_frames: FrameCallback,
) -> (u16, FrameCallback) {
    let target_channels =
        preferred_channels
            .filter(|&c| c == 1 || c == 2)
            .unwrap_or(if source_channels > 2 {
                2
            } else {
                source_channels
            });
    if source_channels > 0 && target_channels != source_channels {
        let mut inner = on_frames;
        let wrapped: FrameCallback = Box::new(move |frames: &[f32]| {
            let mixed = downmix_loopback_frames_bs775(frames, source_channels, target_channels);
            if !mixed.is_empty() {
                inner(&mixed);
            }
        });
        (target_channels, wrapped)
    } else {
        (source_channels, on_frames)
    }
}

impl AudioBackend for CpalAudioBackend {
    fn open_meeting_capture(
        &self,
        config: &StreamConfig,
        include_app_audio: bool,
        on_frames: TimedFrameCallback,
        on_error: StreamErrorCallback,
    ) -> AudioResult<Box<dyn CaptureStream>> {
        // A named native mix must resolve through its own probe. Never replace
        // an unavailable named source with another platform's default output.
        if config.kind == DeviceKind::Loopback
            && config.device_id.as_deref().is_some_and(macos_native_mix)
        {
            let device = self
                .list_macos_loopback_devices()
                .into_iter()
                .find(|d| Some(&d.id) == config.device_id.as_ref())
                .ok_or_else(|| {
                    AudioError::BackendUnavailable(
                        "macOS system audio is unavailable. Check Privacy & Security permissions."
                            .into(),
                    )
                })?;
            return self.loopback_opener.open_timed_loopback(
                &device,
                config,
                include_app_audio,
                on_frames,
                on_error,
            );
        }
        if cfg!(target_os = "linux") && config.kind == DeviceKind::Loopback {
            let device = self.linux_capture_device(config)?;
            return self.loopback_opener.open_timed_loopback(
                &device,
                config,
                include_app_audio,
                on_frames,
                on_error,
            );
        }
        self.open_capture(config, delivery_time(on_frames), on_error)
    }

    fn default_device_key(&self, kind: DeviceKind) -> Option<DeviceKey> {
        // ScreenCaptureKit already follows the system mix. Re-probing it can
        // unnecessarily enumerate all the virtual devices on every tick.
        if kind == DeviceKind::Loopback && cfg!(target_os = "macos") {
            return None;
        }
        if kind == DeviceKind::Loopback && !cfg!(target_os = "windows") {
            return self
                .list_loopback_devices()
                .ok()?
                .iter()
                .find(|d| d.is_default)
                .map(AudioDevice::key);
        }
        let host = cpal::default_host();
        let device = match kind {
            DeviceKind::Input => host.default_input_device(),
            DeviceKind::Loopback => host.default_output_device(),
        }?;
        Some(DeviceKey::new(device.name().ok()?, host.id().name()))
    }

    fn list_input_devices(&self) -> AudioResult<Vec<AudioDevice>> {
        let host = cpal::default_host();
        let host_api = host.id().name();
        let default_name = host.default_input_device().and_then(|d| d.name().ok());
        let devices = host
            .input_devices()
            .map_err(|e| AudioError::BackendUnavailable(e.to_string()))?;
        Ok(devices
            .enumerate()
            .filter_map(|(idx, dev)| {
                cpal_device_to_info(
                    &dev,
                    idx,
                    host_api,
                    DeviceKind::Input,
                    default_name.as_deref(),
                )
            })
            .collect())
    }

    fn list_loopback_devices(&self) -> AudioResult<Vec<AudioDevice>> {
        if cfg!(target_os = "linux") {
            return Ok(self.list_linux_loopback_devices());
        }
        if cfg!(target_os = "macos") {
            return Ok(self.list_macos_loopback_devices());
        }
        if !cfg!(target_os = "windows") {
            return Ok(Vec::new());
        }
        let host = cpal::default_host();
        let host_api = host.id().name();
        let default_name = host.default_output_device().and_then(|d| d.name().ok());
        let devices = host
            .output_devices()
            .map_err(|e| AudioError::BackendUnavailable(e.to_string()))?;
        Ok(devices
            .enumerate()
            .filter_map(|(idx, dev)| {
                cpal_device_to_info(
                    &dev,
                    idx,
                    host_api,
                    DeviceKind::Loopback,
                    default_name.as_deref(),
                )
            })
            .collect())
    }

    fn open_capture(
        &self,
        config: &StreamConfig,
        on_frames: FrameCallback,
        on_error: StreamErrorCallback,
    ) -> AudioResult<Box<dyn CaptureStream>> {
        if config.kind == DeviceKind::Loopback {
            if cfg!(target_os = "linux") {
                let device = self.linux_capture_device(config)?;
                return self
                    .loopback_opener
                    .open_loopback(&device, config, on_frames, on_error);
            }
            if cfg!(target_os = "macos") {
                let cap = self.probe_macos_loopback();
                if !cap.ready {
                    return Err(AudioError::BackendUnavailable(cap.detail));
                }
                let devices = self.list_macos_loopback_devices();
                let selected = if let Some(ref target_id) = config.device_id {
                    devices
                        .into_iter()
                        .find(|d| d.id == *target_id || d.name == *target_id)
                        .ok_or_else(|| AudioError::DeviceNotFound(target_id.clone()))?
                } else {
                    cap.device.ok_or_else(|| {
                        AudioError::DeviceNotFound("No macOS loopback device available".to_owned())
                    })?
                };
                if macos_native_mix(&selected.id) {
                    return self
                        .loopback_opener
                        .open_loopback(&selected, config, on_frames, on_error);
                }
                // CoreAudio virtual loopback devices (e.g. BlackHole) can be opened via the
                // injected opener or as standard cpal CoreAudio input endpoints.
                let mut input_cfg = config.clone();
                input_cfg.kind = DeviceKind::Input;
                input_cfg.device_id = Some(selected.name.clone());
                return self.open_capture(&input_cfg, on_frames, on_error);
            }
            if !cfg!(target_os = "windows") {
                return Err(AudioError::BackendUnavailable(
                    "System-audio loopback capture is not supported on this platform".to_owned(),
                ));
            }
        }

        let cfg_clone = config.clone();
        let active = Arc::new(AtomicBool::new(true));
        let active_bg = Arc::clone(&active);
        let (ready_tx, ready_rx) = mpsc::channel::<AudioResult<CaptureStreamFormat>>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();

        let owner_thread = thread::Builder::new()
            .name("ow-cpal-stream".to_owned())
            .spawn(move || {
                let open_res = (|| -> AudioResult<(cpal::Stream, CaptureStreamFormat)> {
                    let host = cpal::default_host();
                    let host_api = host.id().name();

                    let (device, info) = match cfg_clone.kind {
                        DeviceKind::Input => {
                            let default_name =
                                host.default_input_device().and_then(|d| d.name().ok());
                            if let Some(ref target_id) = cfg_clone.device_id {
                                let iter = host
                                    .input_devices()
                                    .map_err(|e| AudioError::BackendUnavailable(e.to_string()))?;
                                iter.enumerate()
                                    .find_map(|(idx, dev)| {
                                        let info = cpal_device_to_info(
                                            &dev,
                                            idx,
                                            host_api,
                                            DeviceKind::Input,
                                            default_name.as_deref(),
                                        )?;
                                        if info.id == *target_id || info.name == *target_id {
                                            Some((dev, info))
                                        } else {
                                            None
                                        }
                                    })
                                    .ok_or_else(|| AudioError::DeviceNotFound(target_id.clone()))?
                            } else {
                                let dev = host.default_input_device().ok_or_else(|| {
                                    AudioError::DeviceNotFound(
                                        "No audio device available".to_owned(),
                                    )
                                })?;
                                let info = cpal_device_to_info(
                                    &dev,
                                    0,
                                    host_api,
                                    DeviceKind::Input,
                                    default_name.as_deref(),
                                )
                                .ok_or_else(|| {
                                    AudioError::DeviceNotFound(
                                        "No audio device available".to_owned(),
                                    )
                                })?;
                                (dev, info)
                            }
                        }
                        DeviceKind::Loopback => {
                            let default_name =
                                host.default_output_device().and_then(|d| d.name().ok());
                            if let Some(ref target_id) = cfg_clone.device_id {
                                let iter = host
                                    .output_devices()
                                    .map_err(|e| AudioError::BackendUnavailable(e.to_string()))?;
                                iter.enumerate()
                                    .find_map(|(idx, dev)| {
                                        let info = cpal_device_to_info(
                                            &dev,
                                            idx,
                                            host_api,
                                            DeviceKind::Loopback,
                                            default_name.as_deref(),
                                        )?;
                                        if info.id == *target_id || info.name == *target_id {
                                            Some((dev, info))
                                        } else {
                                            None
                                        }
                                    })
                                    .ok_or_else(|| AudioError::DeviceNotFound(target_id.clone()))?
                            } else {
                                let dev = host.default_output_device().ok_or_else(|| {
                                    AudioError::DeviceNotFound(
                                        "No loopback output device available".to_owned(),
                                    )
                                })?;
                                let info = cpal_device_to_info(
                                    &dev,
                                    0,
                                    host_api,
                                    DeviceKind::Loopback,
                                    default_name.as_deref(),
                                )
                                .ok_or_else(|| {
                                    AudioError::DeviceNotFound(
                                        "No loopback output device available".to_owned(),
                                    )
                                })?;
                                (dev, info)
                            }
                        }
                    };

                    let supported = select_cpal_config(
                        &device,
                        cfg_clone.kind,
                        cfg_clone.preferred_sample_rate,
                        cfg_clone.preferred_channels,
                    )?;
                    let source_channels = supported.channels();
                    let (output_channels, wrapped_on_frames) =
                        if cfg_clone.kind == DeviceKind::Loopback {
                            wrap_loopback_downmix_callback(
                                source_channels,
                                cfg_clone.preferred_channels,
                                on_frames,
                            )
                        } else {
                            (source_channels, on_frames)
                        };
                    let format = CaptureStreamFormat {
                        sample_rate: supported.sample_rate().0,
                        channels: output_channels,
                        device: info,
                    };
                    let stream = build_cpal_stream_for_format(
                        &device,
                        &supported,
                        wrapped_on_frames,
                        on_error,
                    )?;
                    Ok((stream, format))
                })();

                match open_res {
                    Ok((stream, format)) => {
                        let _ = ready_tx.send(Ok(format));
                        // Hold stream alive on this thread until stop signal arrives.
                        let _ = stop_rx.recv();
                        drop(stream);
                    }
                    Err(err) => {
                        let _ = ready_tx.send(Err(err));
                    }
                }
                active_bg.store(false, Ordering::Release);
            })
            .map_err(|e| AudioError::StreamOpenFailed(e.to_string()))?;

        let format = match ready_rx.recv() {
            Ok(Ok(fmt)) => fmt,
            Ok(Err(err)) => {
                let _ = owner_thread.join();
                return Err(err);
            }
            Err(_) => {
                let _ = owner_thread.join();
                return Err(AudioError::StreamOpenFailed(
                    "audio stream thread exited unexpectedly".to_owned(),
                ));
            }
        };

        Ok(Box::new(CpalCaptureStream {
            format,
            active,
            stop_tx: Some(stop_tx),
            owner_thread: Some(owner_thread),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct ScriptedLoopbackOpener {
        frames: Vec<f32>,
        opened_devices: Arc<Mutex<Vec<String>>>,
    }

    struct CompletedFakeStream {
        format: CaptureStreamFormat,
        active: Arc<AtomicBool>,
    }

    impl CaptureStream for CompletedFakeStream {
        fn format(&self) -> &CaptureStreamFormat {
            &self.format
        }

        fn is_active(&self) -> bool {
            self.active.load(Ordering::Acquire)
        }

        fn stop(&mut self) {
            self.active.store(false, Ordering::Release);
        }
    }

    impl LoopbackStreamOpener for ScriptedLoopbackOpener {
        fn open_loopback(
            &self,
            device: &AudioDevice,
            config: &StreamConfig,
            mut on_frames: FrameCallback,
            _on_error: StreamErrorCallback,
        ) -> AudioResult<Box<dyn CaptureStream>> {
            self.opened_devices.lock().unwrap().push(device.id.clone());
            let target_ch = config
                .preferred_channels
                .filter(|&c| c == 1 || c == 2)
                .unwrap_or(device.channels);
            let delivered = if target_ch != device.channels {
                downmix_loopback_frames_bs775(&self.frames, device.channels, target_ch)
            } else {
                self.frames.clone()
            };
            on_frames(&delivered);
            Ok(Box::new(CompletedFakeStream {
                format: CaptureStreamFormat {
                    sample_rate: config
                        .preferred_sample_rate
                        .unwrap_or(device.default_sample_rate),
                    channels: target_ch,
                    device: device.clone(),
                },
                active: Arc::new(AtomicBool::new(false)),
            }))
        }
    }

    #[test]
    fn device_name_normalization_and_matching_ladder() {
        assert_eq!(
            display_name("Microphone (2- USB Audio Device"),
            "Microphone (USB Audio Device)"
        );
        assert_eq!(
            display_name("USB Audio Device (hw:1,0)"),
            "USB Audio Device"
        );
        assert_eq!(short_name("Microphone (Blue Snowball)"), "Blue Snowball");
        assert_eq!(short_name("Studio Interface"), "Studio Interface");
        assert_eq!(hostapi_label("Windows WASAPI"), "WASAPI");
        assert!(is_system_alias(SOUND_MAPPER_NAME));

        let devices = vec![
            AudioDevice {
                id: "d0".to_owned(),
                name: "Microphone (2- Blue Yeti Nano Pro)".to_owned(),
                host_api: "MME".to_owned(),
                kind: DeviceKind::Input,
                channels: 1,
                default_sample_rate: 44_100,
                is_default: false,
                default_api: true,
                label: String::new(),
            },
            AudioDevice {
                id: "d1".to_owned(),
                name: "Built-in Mic".to_owned(),
                host_api: "MME".to_owned(),
                kind: DeviceKind::Input,
                channels: 1,
                default_sample_rate: 48_000,
                is_default: true,
                default_api: true,
                label: String::new(),
            },
        ];

        // Match ignoring Windows duplicate prefix "3- " vs "2- ".
        let key = DeviceKey::new("Microphone (3- Blue Yeti Nano Pro)", "MME");
        let matched = match_device(&key, &devices).expect("matched");
        assert_eq!(matched.id, "d0");

        // Ranked candidates puts priority first, then default input.
        let ranked = ranked_candidates(&[key], &devices, &[]);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].id, "d0");
        assert_eq!(ranked[1].id, "d1");
    }

    #[test]
    fn fake_backend_delivers_scripted_sine_frames() {
        let backend = FakeAudioBackend::scripted(FakeAudioSource::Sine {
            freq_hz: 440.0,
            amplitude: 0.5,
            duration_ms: 100,
            sample_rate: 16_000,
            channels: 1,
        });
        let collected = Arc::new(Mutex::new(Vec::<f32>::new()));
        let collected_cb = Arc::clone(&collected);
        let mut stream = backend
            .open_capture(
                &StreamConfig::default(),
                Box::new(move |frames| {
                    collected_cb.lock().unwrap().extend_from_slice(frames);
                }),
                Box::new(|_| {}),
            )
            .expect("open fake stream");

        while stream.is_active() {
            thread::sleep(Duration::from_millis(5));
        }
        stream.stop();

        let data = collected.lock().unwrap();
        assert_eq!(data.len(), 1_600);
    }

    #[test]
    fn pactl_runner_drains_both_pipes_and_times_out_without_using_audio() {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.arg("--list");
        let output =
            PactlLinuxLoopbackProbe::run_probe(&mut command, Duration::from_secs(10)).unwrap();
        assert!(output.status.success());
        assert!(!output.stdout.is_empty());
        let error = PactlLinuxLoopbackProbe::run_probe(&mut command, Duration::ZERO).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn linux_loopback_probe_discovers_pipewire_and_pulseaudio_monitors_only() {
        assert!(is_linux_monitor_name(
            "alsa_output.pci.analog-stereo.monitor"
        ));
        assert!(is_linux_monitor_name(
            "Monitor of Built-in Audio Analog Stereo"
        ));
        assert!(!is_linux_monitor_name("alsa_input.pci.analog-stereo"));

        assert_eq!(
            parse_pactl_server_kind("Server Name: PulseAudio (on PipeWire 1.2.4)\n"),
            LinuxAudioServerKind::PipeWirePulse
        );
        assert_eq!(
            parse_pactl_server_kind("Server Name: pulseaudio\n"),
            LinuxAudioServerKind::PulseAudio
        );

        let detailed = "\
Source #41
\tState: RUNNING
\tName: alsa_input.usb-Blue_Yeti.mono-fallback
\tDescription: Blue Yeti Microphone
\tSample Specification: s16le 1ch 48000Hz
\tMonitor of Sink: n/a

Source #42
\tState: IDLE
\tName: alsa_output.pci-0000_00_1f.3.hdmi-surround.monitor
\tDescription: Monitor of Built-in HDMI 5.1 Surround
\tSample Specification: float32le 6ch 48000Hz
\tMonitor of Sink: alsa_output.pci-0000_00_1f.3.hdmi-surround

Source #43
\tState: RUNNING
\tName: alsa_output.usb-DAC.analog-stereo.monitor
\tDescription: Monitor of USB Headphone DAC
\tSample Specification: float32le 2ch 44100Hz
\tMonitor of Sink: alsa_output.usb-DAC.analog-stereo
";
        let probe = FakeLinuxLoopbackProbe {
            info: Ok("Server Name: PulseAudio (on PipeWire 1.2.4)\n".to_owned()),
            default_sink: Ok(Some("alsa_output.usb-DAC.analog-stereo".to_owned())),
            short_sources: Ok(String::new()),
            detailed_sources: Ok(detailed.to_owned()),
        };

        let cap = probe_linux_loopback_with(&probe);
        assert!(cap.ready);
        assert_eq!(cap.reason, LinuxAudioProbeReason::Ready);
        assert_eq!(cap.server_kind, LinuxAudioServerKind::PipeWirePulse);
        // Microphone Source #41 must be excluded; only the two .monitor sources appear.
        assert_eq!(cap.sources.len(), 2);
        // Default sink monitor is selected and sorted first.
        let selected = cap.monitor_source.expect("monitor selected");
        assert_eq!(selected.id, "alsa_output.usb-DAC.analog-stereo.monitor");
        assert!(selected.is_default_sink_monitor);
        assert_eq!(selected.channels, 2);
        assert_eq!(selected.sample_rate, 44_100);
        assert_eq!(cap.sources[0].id, selected.id);
        // Secondary 5.1 monitor preserves channel count for BS.775 downmix.
        assert_eq!(
            cap.sources[1].id,
            "alsa_output.pci-0000_00_1f.3.hdmi-surround.monitor"
        );
        assert_eq!(cap.sources[1].channels, 6);

        // Requesting a non-monitor microphone id MUST return None (never hijacks mic as loopback).
        assert!(
            select_linux_monitor_source(
                &cap.sources,
                cap.default_sink.as_deref(),
                Some("alsa_input.usb-Blue_Yeti.mono-fallback")
            )
            .is_none()
        );
    }

    #[test]
    fn linux_loopback_probe_never_fabricates_monitor_and_reports_exact_reasons() {
        // 1. Default sink exists, but only a mic input is listed -> MonitorSourceMissing.
        let no_monitor = FakeLinuxLoopbackProbe {
            info: Ok("Server Name: pulseaudio\n".to_owned()),
            default_sink: Ok(Some("alsa_output.speakers".to_owned())),
            short_sources: Ok(
                "1\talsa_input.mic\tmodule-alsa-card.c\ts16le 1ch 48000Hz\tRUNNING\n".to_owned(),
            ),
            detailed_sources: Ok(String::new()),
        };
        let cap = probe_linux_loopback_with(&no_monitor);
        assert!(!cap.ready);
        assert_eq!(cap.reason, LinuxAudioProbeReason::MonitorSourceMissing);
        assert_eq!(cap.reason.as_code(), "monitor_source_missing");
        assert!(cap.monitor_source.is_none());

        // 2. pactl binary missing -> PactlMissing.
        let missing_pactl = FakeLinuxLoopbackProbe {
            info: Err("pactl_missing".to_owned()),
            default_sink: Ok(None),
            short_sources: Ok(String::new()),
            detailed_sources: Ok(String::new()),
        };
        let cap2 = probe_linux_loopback_with(&missing_pactl);
        assert!(!cap2.ready);
        assert_eq!(cap2.reason, LinuxAudioProbeReason::PactlMissing);
        assert_eq!(cap2.server_kind, LinuxAudioServerKind::Unavailable);

        // 3. Connection refused -> AudioServerUnavailable.
        let refused = FakeLinuxLoopbackProbe {
            info: Err("Connection failure: Connection refused".to_owned()),
            default_sink: Ok(None),
            short_sources: Ok(String::new()),
            detailed_sources: Ok(String::new()),
        };
        let cap3 = probe_linux_loopback_with(&refused);
        assert!(!cap3.ready);
        assert_eq!(cap3.reason, LinuxAudioProbeReason::AudioServerUnavailable);
    }

    #[test]
    fn linux_loopback_capture_seam_and_itu_r_bs775_surround_downmix() {
        // 5.1 surround frame layout: [FL, FR, FC, LFE, SL, SR]
        // Frame 0: center-only speech (FC = 1.0, LFE = 1.0 subwoofer rumble that must be rejected!)
        // Frame 1: coherent full-scale unity signal across all 6 channels -> must output 1.0 without clipping!
        // Frame 2: surround-only signal (SL = 1.0, SR = 1.0) -> attenuated by 1/sqrt(2) relative to FL/FR!
        let surround_5_1: Vec<f32> = vec![
            0.0, 0.0, 1.0, 1.0, 0.0, 0.0, // frame 0: FC=1.0, LFE=1.0 (ignored)
            1.0, 1.0, 1.0, 1.0, 1.0, 1.0, // frame 1: full-scale coherent
            0.0, 0.0, 0.0, 0.0, 1.0, 1.0, // frame 2: surround only
            1.0, 1.0, 0.0, 0.0, 0.0, 0.0, // frame 3: front L/R only
            0.0, 0.0, 0.0, 1.0, 0.0, 0.0, // frame 4: LFE-only -> must be 0.0!
        ];

        let c = crate::dsp::BS775_CENTER_GAIN;
        let s = crate::dsp::BS775_SURROUND_GAIN;
        let norm_5_1 = 1.0 / (1.0 + c + s);

        let stereo = downmix_loopback_frames_bs775(&surround_5_1, 6, 2);
        assert_eq!(stereo.len(), 10);
        // Frame 0: Lo = Ro = c * norm
        assert!((f64::from(stereo[0]) - c * norm_5_1).abs() < 1e-6);
        assert!((f64::from(stereo[1]) - c * norm_5_1).abs() < 1e-6);
        // Frame 1: full-scale coherent = 1.0 (zero clipping!)
        assert!((f64::from(stereo[2]) - 1.0).abs() < 1e-6);
        assert!((f64::from(stereo[3]) - 1.0).abs() < 1e-6);
        // Frame 2: surround only = s * norm
        assert!((f64::from(stereo[4]) - s * norm_5_1).abs() < 1e-6);
        // Frame 3: front L/R only = 1.0 * norm
        assert!((f64::from(stereo[6]) - norm_5_1).abs() < 1e-6);
        // Frame 4: LFE only = 0.0 (strictly excluded per ITU-R BS.775-3!)
        assert_eq!(stereo[8], 0.0);
        assert_eq!(stereo[9], 0.0);

        // Verify 7.1 (8ch) also rejects LFE and preserves unity full-scale gain.
        let lfe_only_7_1 = vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
        assert_eq!(
            downmix_loopback_frames_bs775(&lfe_only_7_1, 8, 1),
            vec![0.0]
        );
        let full_7_1 = vec![1.0; 8];
        let full_7_1_mono = downmix_loopback_frames_bs775(&full_7_1, 8, 1);
        assert!((f64::from(full_7_1_mono[0]) - 1.0).abs() < 1e-6);

        // End-to-end injectable Linux loopback backend selection + BS.775 mono downmix!
        let probe = Arc::new(FakeLinuxLoopbackProbe {
            info: Ok("Server Name: PulseAudio (on PipeWire 1.2.4)\n".to_owned()),
            default_sink: Ok(Some("alsa_output.hdmi-surround".to_owned())),
            short_sources: Ok(
                "10\talsa_output.hdmi-surround.monitor\tPipeWire\tfloat32le 6ch 48000Hz\tRUNNING\n\
                 11\talsa_input.mic\tPipeWire\ts16le 1ch 48000Hz\tIDLE\n"
                    .to_owned(),
            ),
            detailed_sources: Ok(String::new()),
        });
        let opened = Arc::new(Mutex::new(Vec::new()));
        let opener = Arc::new(ScriptedLoopbackOpener {
            frames: surround_5_1,
            opened_devices: Arc::clone(&opened),
        });
        let backend = CpalAudioBackend::with_linux_loopback(probe, opener);

        if cfg!(target_os = "linux") {
            let devices = backend
                .list_loopback_devices()
                .expect("list linux loopbacks");
            assert_eq!(devices.len(), 1);
            assert_eq!(devices[0].id, "alsa_output.hdmi-surround.monitor");
            assert_eq!(devices[0].channels, 6);
            assert_eq!(devices[0].host_api, "PipeWire-Pulse");

            let captured = Arc::new(Mutex::new(Vec::<f32>::new()));
            let captured_cb = Arc::clone(&captured);
            let mut stream = backend
                .open_capture(
                    &StreamConfig {
                        device_id: None,
                        kind: DeviceKind::Loopback,
                        preferred_sample_rate: Some(48_000),
                        preferred_channels: Some(1),
                    },
                    Box::new(move |frames| {
                        captured_cb.lock().unwrap().extend_from_slice(frames);
                    }),
                    Box::new(|_| {}),
                )
                .expect("open linux loopback stream");
            assert_eq!(stream.format().channels, 1);
            assert_eq!(stream.format().sample_rate, 48_000);
            assert_eq!(
                opened.lock().unwrap().as_slice(),
                &["alsa_output.hdmi-surround.monitor"]
            );
            stream.stop();

            let mono = captured.lock().unwrap();
            assert_eq!(mono.len(), 5);
            assert!((f64::from(mono[0]) - c * norm_5_1).abs() < 1e-6);
            assert!((f64::from(mono[1]) - 1.0).abs() < 1e-6);
            assert_eq!(mono[4], 0.0);
        }
    }

    #[test]
    fn macos_tap_precedes_screen_recording_and_does_not_require_its_grant() {
        for version in ["", "13.6", "14", "14.1.2", "14.x"] {
            assert!(!supports_process_tap(version), "{version}");
        }
        for version in ["14.2", "14.2.0", "14.10.1", "15", "26.2\n"] {
            assert!(supports_process_tap(version), "{version}");
        }

        #[derive(Debug)]
        struct TapProbe(bool);
        impl MacOsLoopbackProbe for TapProbe {
            fn process_tap_available(&self) -> bool {
                true
            }
            fn screen_recording_preflight(&self) -> bool {
                self.0
            }
            fn macos_major_version(&self) -> Option<u32> {
                Some(14)
            }
            fn virtual_loopback_devices(&self) -> Vec<AudioDevice> {
                vec![]
            }
        }
        for granted in [false, true] {
            let opened = Arc::new(Mutex::new(vec![]));
            let backend = CpalAudioBackend::with_macos_loopback(
                Arc::new(TapProbe(granted)),
                Arc::new(ScriptedLoopbackOpener {
                    opened_devices: opened.clone(),
                    frames: vec![0.25, 0.25],
                }),
            );
            let cap = backend.probe_macos_loopback();
            assert!(cap.ready);
            assert_eq!(
                cap.backend_kind,
                MacOsLoopbackBackendKind::CoreAudioProcessTap
            );
            assert_eq!(cap.screen_recording_granted, granted);
            let devices = backend.list_macos_loopback_devices();
            assert_eq!(ranked_candidates(&[], &devices, &[]), devices);
            assert!(opened.lock().unwrap().is_empty());
            assert_eq!(devices.len(), 1 + usize::from(granted));
            assert!(devices[0].is_default);
            assert_eq!(devices[0].id, CORE_AUDIO_TAP_DEVICE_ID);
            if granted {
                assert!(!devices[1].is_default);
                assert_eq!(devices[1].id, SCREENCAPTUREKIT_DEVICE_ID);
            }
            for id in [CORE_AUDIO_TAP_DEVICE_ID, SCREENCAPTUREKIT_DEVICE_ID] {
                let config = StreamConfig {
                    kind: DeviceKind::Loopback,
                    device_id: Some(id.into()),
                    ..Default::default()
                };
                let result = backend.open_meeting_capture(
                    &config,
                    false,
                    Box::new(|_, frames| assert!(!frames.is_empty())),
                    Box::new(|_| panic!("unexpected error")),
                );
                assert_eq!(result.is_ok(), id == CORE_AUDIO_TAP_DEVICE_ID || granted);
            }
            assert_eq!(opened.lock().unwrap().len(), devices.len());
        }
    }

    #[test]
    fn macos_loopback_probe_handles_sck_preflight_and_coreaudio_virtual_fallback() {
        assert!(is_macos_virtual_loopback_name("BlackHole 2ch"));
        assert!(is_macos_virtual_loopback_name("Loopback Audio"));
        assert!(!is_macos_virtual_loopback_name("MacBook Pro Microphone"));

        // 1. macOS 14 with Screen Recording permission -> ScreenCaptureKit ready.
        let sck_probe = FakeMacOsLoopbackProbe {
            screen_recording_granted: true,
            macos_major_version: Some(14),
            virtual_devices: Vec::new(),
        };
        let cap = probe_macos_loopback_with(&sck_probe);
        assert!(cap.ready);
        assert_eq!(cap.backend_kind, MacOsLoopbackBackendKind::ScreenCaptureKit);
        assert_eq!(
            cap.device.as_ref().map(|d| d.id.as_str()),
            Some(SCREENCAPTUREKIT_DEVICE_ID)
        );

        // 2. macOS 14 without Screen Recording permission, but BlackHole installed -> CoreAudioVirtual.
        let blackhole = AudioDevice {
            id: "loopback:CoreAudio:0:BlackHole 2ch".to_owned(),
            name: "BlackHole 2ch".to_owned(),
            host_api: "CoreAudio".to_owned(),
            kind: DeviceKind::Loopback,
            channels: 2,
            default_sample_rate: 48_000,
            is_default: true,
            default_api: true,
            label: String::new(),
        };
        let fallback_probe = FakeMacOsLoopbackProbe {
            screen_recording_granted: false,
            macos_major_version: Some(14),
            virtual_devices: vec![blackhole.clone()],
        };
        let cap2 = probe_macos_loopback_with(&fallback_probe);
        assert!(cap2.ready);
        assert_eq!(
            cap2.backend_kind,
            MacOsLoopbackBackendKind::CoreAudioVirtual
        );
        assert_eq!(cap2.device, Some(blackhole));

        // 3. No permission and no virtual loopback -> Unavailable with actionable guidance.
        let unavail_probe = FakeMacOsLoopbackProbe {
            screen_recording_granted: false,
            macos_major_version: Some(14),
            virtual_devices: Vec::new(),
        };
        let cap3 = probe_macos_loopback_with(&unavail_probe);
        assert!(!cap3.ready);
        assert_eq!(cap3.backend_kind, MacOsLoopbackBackendKind::Unavailable);
        assert!(cap3.detail.contains("Screen Recording"));
    }

    #[test]
    #[ignore = "interactive"]
    fn cpal_lists_real_host_devices() {
        let backend = CpalAudioBackend::new();
        let inputs = backend.list_input_devices().expect("list inputs");
        let loopbacks = backend.list_loopback_devices().expect("list loopbacks");
        assert!(!inputs.is_empty() || !loopbacks.is_empty());
    }
}
