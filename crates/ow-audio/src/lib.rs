//! Microphone capture, system audio loopback, VAD, resampling/DSP, WAV I/O,
//! and crash-resilient recording journals for OpenWhisper.

pub mod backend;
pub mod cues;
pub mod dsp;
pub mod echo;
pub mod error;
pub mod input_preferences;
pub mod journal;
#[cfg(any(target_os = "macos", test))]
mod macos;
pub mod media;
pub mod meeting;
#[cfg(any(target_os = "linux", test))]
mod monitor_clock;
pub mod player;
#[cfg(any(target_os = "linux", test))]
mod pulse;
pub mod recorder;
pub mod splitter;
pub mod system_audio;
pub mod vad;
pub mod wav;

pub use backend::{
    AudioBackend, AudioDevice, CORE_AUDIO_TAP_DEVICE_ID, CaptureStream, CaptureStreamFormat,
    CpalAudioBackend, DefaultMacOsLoopbackProbe, DeviceKey, DeviceKind, FakeAudioBackend,
    FakeAudioInjector, FakeAudioSource, FakeLinuxLoopbackProbe, FakeMacOsLoopbackProbe,
    LINUX_MONITOR_SUFFIX, LinuxAudioCapability, LinuxAudioProbeReason, LinuxAudioServerKind,
    LinuxLoopbackProbe, LinuxMonitorSource, LoopbackStreamOpener, MacOsLoopbackBackendKind,
    MacOsLoopbackCapability, MacOsLoopbackOpener, MacOsLoopbackProbe, PactlLinuxLoopbackProbe,
    SCREENCAPTUREKIT_DEVICE_ID, StreamConfig, downmix_loopback_frames_bs775, is_linux_monitor_name,
    is_macos_virtual_loopback_name, parse_macos_major_version, parse_pactl_detailed_sources,
    parse_pactl_server_kind, parse_pactl_short_sources, probe_linux_loopback,
    probe_linux_loopback_with, probe_macos_loopback, probe_macos_loopback_with,
    request_screen_audio_permission, select_linux_monitor_source, wrap_loopback_downmix_callback,
};
pub use dsp::{
    AudioWindow, BS775_CENTER_GAIN, BS775_SURROUND_GAIN, DEFAULT_CAPTURE_SAMPLE_RATE_HZ, DcBlocker,
    LEVEL_HISTOGRAM_MAX_DB, LEVEL_HISTOGRAM_MIN_DB, LOUDNESS_CEILING_DB, LOUDNESS_FLOOR_DB,
    LevelMeter, LoudnessMetrics, RIBBON_HISTORY_SECS, RIBBON_RELEASE_SECS, RIBBON_SAMPLES,
    SilenceTrimConfig, SincResampler, TARGET_SAMPLE_RATE_HZ, VoiceRibbonMeter, WindowSplitter,
    downmix_bs775_to_mono_f32, downmix_bs775_to_stereo_f32,
};
pub use error::{AudioError, AudioResult};
pub use journal::{
    JournalConfig, JournalFormat, JournalManifest, RecordingJournal, RecoveredSession,
    parse_session_format, recover_incomplete_sessions, recover_recordings, recovered_wav_filename,
    recovery_directory,
};
pub use player::{
    AudioPlaybackBackend, AudioPlayer, CpalPlaybackBackend, FakePlaybackBackend, FakeStreamRecord,
    PlaybackHandle, PlaybackState, WaveformPeaks, compute_waveform_peaks,
};
pub use recorder::{
    AudioRecorder, AudioRingBuffer, RecorderCallbacks, RecorderConfig, RecordingResult,
    format_start_error,
};
pub use splitter::{
    DEFAULT_MAX_FILE_SIZE_MB, DEFAULT_MIN_CHUNK_SECS, DEFAULT_OVERLAP_SECS, DEFAULT_SILENCE_SECS,
    DEFAULT_SILENCE_THRESHOLD, SplitLimits, WAV_HEADER_BYTES, chunk_boundary, chunk_limits,
    combine_transcriptions, convolve_same_f64, find_best_silence, find_split_points,
    generate_time_based_splits, moving_average, split_audio_file,
};
pub use vad::{
    AdaptiveVad, PostRollConfig, PostRollGate, SpeechSegment, SplitReason, VadConfig, VadEvent,
    VadFrameResult, VadState, detect_speech_segments,
};
pub use wav::{
    BEXT_SIZE, MAX_RIFF_SIZE, ORIGINATOR, SOFTWARE, WavAudio, WavHeaderInfo, WavOrigination,
    WavSidecarMetadata, append_origination, is_mono_pcm16, probe_wav_header, read_bext_origination,
    read_bext_originator, read_info_icrd, read_info_isft, read_sidecar, read_wav_as_16k_mono_f32,
    read_wav_as_16k_mono_i16, read_wav_i16, sidecar_path, write_sidecar, write_wav_16k_mono_f32,
    write_wav_16k_mono_i16, write_wav_atomic_with_origination, write_wav_pcm16,
};
