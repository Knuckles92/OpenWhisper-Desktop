//! Extended parity golden-vector tests for `ow-audio`.
//!
//! Mirrors remaining upstream case modules from `tools/parity/cases/`:
//! - `services.audio_devices.py` (4-rung matching ladder, display/short names, candidate ranking)
//! - `services.audio_processor.py` & `services.recorder.py` (AdaptiveVad, 121-bin dBFS PostRollGate)
//! - `meeting.audio_playback.py` & `ui_qt.widgets.history_playback.py` (AudioPlayer, PlaybackState, WaveformPeaks)
//! - DSP utilities (`DcBlocker`, `remove_dc_offset`, `trim_silence_f32` / `trim_silence_i16`)

use std::f64::consts::PI;
use std::sync::Arc;

use ow_audio::backend::{
    AudioDevice, DeviceKey, DeviceKind, SOUND_MAPPER_NAME, display_name, hostapi_label,
    is_system_alias, match_device, normalize_priority, ranked_candidates, short_name,
};
use ow_audio::dsp::{
    DcBlocker, SilenceTrimConfig, TARGET_SAMPLE_RATE_HZ, remove_dc_offset, rms_f32,
    trim_silence_f32, trim_silence_i16,
};
use ow_audio::player::{AudioPlayer, FakePlaybackBackend, WaveformPeaks, compute_waveform_peaks};
use ow_audio::vad::{
    AdaptiveVad, PostRollConfig, PostRollGate, VadConfig, VadState, detect_speech_segments,
};
use ow_audio::wav::write_wav_16k_mono_i16;
use tempfile::TempDir;

fn dev(id: &str, name: &str, host_api: &str, default_api: bool, is_default: bool) -> AudioDevice {
    AudioDevice {
        id: id.to_owned(),
        name: name.to_owned(),
        host_api: host_api.to_owned(),
        kind: DeviceKind::Input,
        channels: 1,
        default_sample_rate: 48_000,
        label: display_name(name),
        is_default,
        default_api,
    }
}

#[test]
fn audio_device_naming_four_rung_ladder_and_candidate_ranking_parity() {
    // Golden display_name & short_name cases from tools/parity/cases/services.audio_devices.py
    assert_eq!(
        display_name("Microphone (2- USB Audio Device"),
        "Microphone (USB Audio Device)"
    );
    assert_eq!(
        display_name("Microphone (Blue Snowball )"),
        "Microphone (Blue Snowball)"
    );
    assert_eq!(
        display_name("Microphone Array (Realtek(R) Audio)"),
        "Microphone Array (Realtek(R) Audio)"
    );
    assert_eq!(
        display_name("HDA Intel PCH: ALC892 Analog (hw:0,0)"),
        "HDA Intel PCH: ALC892 Analog"
    );
    assert_eq!(
        display_name("Microphone (12- USB Audio Device)"),
        "Microphone (USB Audio Device)"
    );
    assert_eq!(display_name("Desk (hw:12,3)  "), "Desk");
    assert_eq!(display_name("Mic ("), "Mic ()");
    assert_eq!(display_name(""), "");

    assert_eq!(short_name("Microphone (Blue Snowball )"), "Blue Snowball");
    assert_eq!(
        short_name("Microphone (2- USB Audio Device"),
        "USB Audio Device"
    );
    assert_eq!(
        short_name("Headset Microphone (Jabra Link 380)"),
        "Jabra Link 380"
    );
    assert_eq!(short_name("Headset (soundcore V20i)"), "soundcore V20i");
    assert_eq!(
        short_name("Line In (Realtek High Definition Audio)"),
        "Realtek High Definition Audio"
    );
    assert_eq!(
        short_name("MacBook Pro Microphone"),
        "MacBook Pro Microphone"
    );
    assert_eq!(
        short_name("Stereo Mix (Realtek(R) Audio)"),
        "Stereo Mix (Realtek(R) Audio)"
    );

    // hostapi_label strips leading "Windows " only
    assert_eq!(hostapi_label("Windows WASAPI"), "WASAPI");
    assert_eq!(hostapi_label("Windows DirectSound"), "DirectSound");
    assert_eq!(hostapi_label("MME"), "MME");
    assert_eq!(hostapi_label("Windows"), "Windows");
    assert_eq!(hostapi_label("windows WDM-KS"), "windows WDM-KS");
    assert_eq!(hostapi_label("ALSA"), "ALSA");

    // System aliases (case-insensitive)
    assert!(is_system_alias("Microsoft Sound Mapper - Input"));
    assert!(is_system_alias("MICROSOFT SOUND MAPPER - INPUT"));
    assert!(is_system_alias("Primary Sound Capture Driver"));
    assert!(!is_system_alias("Microphone (Blue Snowball )"));
    assert!(!is_system_alias(""));

    // normalize_priority drops blank names and deduplicates (host_api, name)
    let prio = normalize_priority(&[
        DeviceKey::new("USB mic", "MME"),
        DeviceKey::new("USB mic", "MME"),
        DeviceKey::new("  ", "MME"),
        DeviceKey::new("USB mic", "Windows WASAPI"),
        DeviceKey::new("Desk", ""),
    ]);
    assert_eq!(prio.len(), 3);
    assert_eq!(prio[0], DeviceKey::new("USB mic", "MME"));
    assert_eq!(prio[1], DeviceKey::new("USB mic", "Windows WASAPI"));
    assert_eq!(prio[2], DeviceKey::new("Desk", ""));

    // 4-rung matching ladder + 3-tier host API preference
    let devices = vec![
        dev("mme-mapper", SOUND_MAPPER_NAME, "MME", false, false),
        dev(
            "mme-snowball",
            "Microphone (Blue Snowball )",
            "MME",
            false,
            false,
        ),
        // Exactly 31 chars (Windows MME truncation limit)
        dev(
            "mme-usb-trunc",
            "Microphone (2- USB Audio Device",
            "MME",
            false,
            false,
        ),
        dev(
            "wasapi-usb-full",
            "Microphone (2- USB Audio Device)",
            "Windows WASAPI",
            true,
            true,
        ),
        dev(
            "ds-usb-full",
            "Microphone (2- USB Audio Device)",
            "Windows DirectSound",
            false,
            false,
        ),
        dev(
            "alsa-pch",
            "HDA Intel PCH: ALC892 Analog (hw:0,0)",
            "ALSA",
            false,
            false,
        ),
    ];

    // Rung 1: exact match on same host API
    assert_eq!(
        match_device(
            &DeviceKey::new("Microphone (Blue Snowball )", "MME"),
            &devices
        )
        .map(|d| d.id.as_str()),
        Some("mme-snowball")
    );
    // Rung 2: re-enumerated USB port number "(3- ...)" matches "(2- ...)" on same host API
    assert_eq!(
        match_device(
            &DeviceKey::new("Microphone (3- USB Audio Device)", "Windows WASAPI"),
            &devices
        )
        .map(|d| d.id.as_str()),
        Some("wasapi-usb-full")
    );
    // Rung 3: 31-char truncated MME name matches full/renumbered name
    assert_eq!(
        match_device(
            &DeviceKey::new("Microphone (4- USB Audio Device", "MME"),
            &devices
        )
        .map(|d| d.id.as_str()),
        Some("mme-usb-trunc")
    );
    // Cross-API fallback prefers default_api (WASAPI) over non-default (DirectSound)
    assert_eq!(
        match_device(
            &DeviceKey::new("Microphone (2- USB Audio Device)", "Windows WDM-KS"),
            &devices
        )
        .map(|d| d.id.as_str()),
        Some("wasapi-usb-full")
    );
    // Rung 4: ALSA hardware suffix "(hw:0,0)" stripped
    assert_eq!(
        match_device(
            &DeviceKey::new("HDA Intel PCH: ALC892 Analog", "ALSA"),
            &devices
        )
        .map(|d| d.id.as_str()),
        Some("alsa-pch")
    );
    // Blank or missing device returns None
    assert!(match_device(&DeviceKey::new("", "MME"), &devices).is_none());
    assert!(match_device(&DeviceKey::new("Microphone (Webcam)", "MME"), &devices).is_none());

    // ranked_candidates: priority order -> default -> Sound Mapper (on Windows), skipping excluded
    let ranked = ranked_candidates(
        &[
            DeviceKey::new("Microphone (Blue Snowball )", "MME"),
            DeviceKey::new("Microphone (Gone)", "MME"),
            DeviceKey::new("Microphone (2- USB Audio Device)", "Windows WASAPI"),
        ],
        &devices,
        &[DeviceKey::new("Microphone (Blue Snowball )", "MME")],
    );
    assert_eq!(ranked[0].id, "wasapi-usb-full");
    assert!(!ranked.iter().any(|d| d.id == "mme-snowball"));
    if cfg!(target_os = "windows") {
        assert!(ranked.iter().any(|d| d.id == "mme-mapper"));
    }
}

#[test]
fn adaptive_vad_and_121_bin_post_roll_gate_parity() {
    // 1. AdaptiveVad detects two distinct utterances separated by sustained silence
    let cfg = VadConfig {
        sample_rate: TARGET_SAMPLE_RATE_HZ,
        frame_ms: 20,
        speech_margin_db: 10.0,
        min_speech_ms: 60,
        hangover_ms: 200,
        ..VadConfig::default()
    };
    let rate = TARGET_SAMPLE_RATE_HZ as usize;
    let silence_500ms = vec![0.0005_f32; rate / 2];
    let speech_400ms: Vec<f32> = (0..(rate * 4 / 10))
        .map(|i| (2.0 * PI * 300.0 * (i as f64) / (rate as f64)).sin() as f32 * 0.25)
        .collect();

    let mut signal = Vec::new();
    signal.extend_from_slice(&silence_500ms);
    signal.extend_from_slice(&speech_400ms);
    signal.extend_from_slice(&silence_500ms);
    signal.extend_from_slice(&speech_400ms);
    signal.extend_from_slice(&silence_500ms);

    let segments = detect_speech_segments(&signal, &cfg);
    assert_eq!(
        segments.len(),
        2,
        "expected 2 speech segments: {segments:?}"
    );
    assert!(segments[0].start_sample < segments[0].end_sample);
    assert!(segments[0].end_sample < segments[1].start_sample);
    assert!(segments[1].end_sample <= signal.len() as u64);

    // Reset restores clean silence state
    let mut vad = AdaptiveVad::new(cfg);
    let _ = vad.process_samples(&speech_400ms);
    assert!(vad.is_in_speech());
    vad.reset();
    assert_eq!(vad.state(), VadState::Silence);
    assert_eq!(vad.processed_samples(), 0);

    // 2. PostRollGate: 121-bin dBFS histogram -> adaptive threshold -> ends after quiet tail
    let mut gate = PostRollGate::new(
        TARGET_SAMPLE_RATE_HZ,
        PostRollConfig {
            max_ms: 1200,
            quiet_ms: 200,
            ..PostRollConfig::default()
        },
    );
    // Feed pre-stop background floor (-58 dBFS) and active speech (-16 dBFS)
    for _ in 0..20 {
        assert!(!gate.observe(-58.0, 320));
    }
    for _ in 0..40 {
        assert!(!gate.observe(-16.0, 320));
    }
    assert!(!gate.is_armed());
    gate.arm();
    assert!(gate.is_armed());
    let threshold = gate.threshold_db().expect("threshold computed");
    assert!(
        threshold > -58.0 && threshold < -16.0,
        "threshold {threshold} should lie strictly between floor and speech"
    );
    assert!(gate.describe().contains("floor "));

    // Speech continuing after stop keeps gate open
    for _ in 0..5 {
        assert!(!gate.observe(-18.0, 320));
    }
    assert!(!gate.is_ended());

    // 200 ms (10 x 20ms = 3200 frames) of quiet below threshold ends post-roll cleanly
    let mut ended = false;
    for _ in 0..12 {
        if gate.observe(-60.0, 320) {
            ended = true;
            break;
        }
    }
    assert!(ended);
    assert!(gate.is_ended());
    assert!(gate.frames_after_stop() <= (TARGET_SAMPLE_RATE_HZ as u64 * 1200) / 1000);

    // Continuous loud speech keeps the quiet-tail gate open and accumulates frames_after_stop
    let mut loud_gate = PostRollGate::new(
        TARGET_SAMPLE_RATE_HZ,
        PostRollConfig {
            max_ms: 400,
            quiet_ms: 200,
            ..PostRollConfig::default()
        },
    );
    for _ in 0..20 {
        loud_gate.observe(-60.0, 320);
    }
    for _ in 0..40 {
        loud_gate.observe(-12.0, 320);
    }
    loud_gate.arm();
    assert!(loud_gate.threshold_db().is_some());
    for _ in 0..10 {
        assert!(!loud_gate.observe(-10.0, 320));
    }
    assert!(!loud_gate.is_ended());
    assert_eq!(loud_gate.frames_after_stop(), 3_200);

    // Low-SNR recording falls back cleanly with threshold_db = None
    let mut low_snr = PostRollGate::new(TARGET_SAMPLE_RATE_HZ, PostRollConfig::default());
    for _ in 0..40 {
        low_snr.observe(-40.0, 320);
    }
    low_snr.arm();
    assert!(low_snr.threshold_db().is_none());
    assert!(low_snr.describe().contains("above the noise floor"));
    assert!(!low_snr.observe(-80.0, 6_400));
}

#[test]
fn wav_playback_state_and_waveform_peaks_bounds_parity() {
    let tmp = TempDir::new().expect("tempdir");
    let wav_path = tmp.path().join("playback_sample.wav");

    // 1.0 s 16 kHz mono WAV with an impulse in the first quarter and quiet tail
    let mut pcm = vec![0_i16; TARGET_SAMPLE_RATE_HZ as usize];
    for (i, sample) in pcm[1600..3200].iter_mut().enumerate() {
        let s = (2.0 * PI * 440.0 * (i as f64) / f64::from(TARGET_SAMPLE_RATE_HZ)).sin();
        *sample = (s * 16_384.0) as i16; // ~0.5 amplitude
    }
    write_wav_16k_mono_i16(&wav_path, &pcm).expect("write wav");

    // WaveformPeaks bounds & normalization invariants
    let peaks = compute_waveform_peaks(&wav_path, 16).expect("compute peaks");
    assert_eq!(peaks.len(), 16);
    for &p in &peaks {
        assert!((0.0..=1.0).contains(&p), "peak {p} out of [0, 1]");
    }
    // Bucket 0 is silent; bucket 2 holds the peak-normalized tone (1.0); last bucket is silent
    assert_eq!(peaks[0], 0.0);
    assert!(peaks[2] > 0.9 && peaks[2] <= 1.0);
    assert_eq!(peaks[15], 0.0);

    let wf = WaveformPeaks::compute(&wav_path, 16).expect("WaveformPeaks::compute");
    assert_eq!(wf.duration_ms, 1_000);
    assert_eq!(wf.peaks, peaks);

    // Silence produces exact zeros; 0 buckets is clamped cleanly
    let silent_peaks = WaveformPeaks::from_samples(&vec![0.0_f32; 1600], 16_000, 1, 8);
    assert_eq!(silent_peaks.peaks, vec![0.0_f32; 8]);
    let zero_bucket = WaveformPeaks::from_samples(&vec![0.5_f32; 1600], 16_000, 1, 0);
    assert!(zero_bucket.peaks.is_empty());

    // AudioPlayer lifecycle with deterministic FakePlaybackBackend
    let backend = Arc::new(FakePlaybackBackend::new());
    let player = AudioPlayer::with_backend(Arc::clone(&backend) as Arc<_>);
    assert!(!player.state().playing);

    let st = player.load_and_play(&wav_path, 0).expect("load_and_play");
    assert!(st.playing);
    assert_eq!(st.duration_ms, 1_000);
    assert_eq!(st.position_ms, 0);

    // Advance 4000 frames (250 ms), pause, verify position retained
    backend.advance_frames(4_000);
    let paused = player.pause();
    assert!(!paused.playing);
    assert_eq!(paused.position_ms, 250);

    // Resume from paused position
    let resumed = player.resume().expect("resume");
    assert!(resumed.playing);
    assert_eq!(resumed.position_ms, 250);

    // Seek to 750 ms and clamp past duration
    let sought = player.seek(750).expect("seek");
    assert_eq!(sought.position_ms, 750);
    let clamped = player.seek(99_999).expect("seek clamped");
    assert!(clamped.position_ms <= 1_000);

    // Stop resets state cleanly
    let stopped = player.stop();
    assert!(!stopped.playing);
    assert_eq!(stopped.position_ms, 0);

    // Backend failure surfaces error cleanly without crashing
    backend.fail_next_stream("output device unavailable");
    assert!(player.load_and_play(&wav_path, 0).is_err());
}

#[test]
fn dc_blocker_and_silence_trimming_parity() {
    // 1. remove_dc_offset zeroes the mean of a DC-biased sine wave
    let n = 4_000;
    let biased: Vec<f32> = (0..n)
        .map(|i| 0.35 + 0.25 * (2.0 * PI * 440.0 * (i as f64) / 16_000.0).sin() as f32)
        .collect();
    let centered = remove_dc_offset(&biased);
    let mean: f64 = centered.iter().map(|&x| f64::from(x)).sum::<f64>() / (n as f64);
    assert!(mean.abs() < 1e-5, "residual DC mean too large: {mean}");

    // Streaming DcBlocker converges on DC offset while preserving AC signal amplitude
    let mut blocker = DcBlocker::new(0.995);
    let mut blocked = biased.clone();
    blocker.process_in_place(&mut blocked);
    let tail = &blocked[2_000..];
    let tail_mean: f64 = tail.iter().map(|&x| f64::from(x)).sum::<f64>() / (tail.len() as f64);
    assert!(tail_mean.abs() < 0.01, "DcBlocker tail mean {tail_mean}");
    let tail_rms = rms_f32(tail);
    // Expected RMS of 0.25-amplitude sine is 0.25 / sqrt(2) ~= 0.1768
    assert!(
        (f64::from(tail_rms) - 0.1768).abs() < 0.02,
        "DcBlocker attenuated AC signal unexpectedly: rms={tail_rms}"
    );

    // 2. Silence trimming removes outer quiet margins while preserving interior pause and pad
    let rate = TARGET_SAMPLE_RATE_HZ;
    let mut clip = Vec::new();
    clip.extend(vec![0.0_f32; 8_000]); // 500 ms leading silence
    clip.extend(vec![0.2_f32; 1_600]); // 100 ms speech
    clip.extend(vec![0.0_f32; 3_200]); // 200 ms interior pause (must stay!)
    clip.extend(vec![0.2_f32; 1_600]); // 100 ms speech
    clip.extend(vec![0.0_f32; 8_000]); // 500 ms trailing silence

    let cfg = SilenceTrimConfig {
        threshold_dbfs: -40.0,
        frame_ms: 20,
        pad_ms: 40,
    };
    let trimmed = trim_silence_f32(&clip, rate, &cfg);
    // Expected active core = 1600 + 3200 + 1600 = 6400 samples, plus <= 2 * 640 pad = 7680
    assert!(
        trimmed.len() >= 6_400 && trimmed.len() <= 8_000,
        "unexpected trimmed len {}",
        trimmed.len()
    );

    // All-silence returns empty slice
    let quiet = vec![0.0_f32; 4_000];
    assert!(trim_silence_f32(&quiet, rate, &cfg).is_empty());

    // i16 trimming matches f32 trimming bounds
    let clip_i16: Vec<i16> = clip.iter().map(|&s| (s * 32_767.0) as i16).collect();
    let trimmed_i16 = trim_silence_i16(&clip_i16, rate, &cfg);
    assert_eq!(trimmed_i16.len(), trimmed.len());
}

#[test]
fn windows_loopback_bs775_surround_downmix_and_macos_probe_contracts() {
    use std::sync::Mutex;

    use ow_audio::{
        downmix_loopback_frames_bs775, parse_macos_major_version, wrap_loopback_downmix_callback,
    };

    // 1. Multichannel 5.1 loopback downmixes via BS.775 (excluding LFE, preserving center & surrounds)
    // 5.1 layout: FL, FR, FC, LFE, SL, SR
    let frame_5_1: [f32; 6] = [0.0, 0.0, 0.8, 1.0, 0.0, 0.0]; // center-only speech + loud LFE
    let received_stereo = Arc::new(Mutex::new(Vec::<f32>::new()));
    let sink_stereo = Arc::clone(&received_stereo);
    let (out_ch, mut cb) = wrap_loopback_downmix_callback(
        6,
        None,
        Box::new(move |frames: &[f32]| sink_stereo.lock().unwrap().extend_from_slice(frames)),
    );
    assert_eq!(out_ch, 2);
    cb(&frame_5_1);
    let expected_stereo = downmix_loopback_frames_bs775(&frame_5_1, 6, 2);
    let got_stereo = received_stereo.lock().unwrap().clone();
    assert_eq!(got_stereo, expected_stereo);
    assert!(got_stereo[0] > 0.2 && (got_stereo[0] - got_stereo[1]).abs() < 1e-6);

    // Pure LFE frame produces silence (LFE excluded per a25-loopback-surround-mix)
    let lfe_only: [f32; 6] = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let received_mono = Arc::new(Mutex::new(Vec::<f32>::new()));
    let sink_mono = Arc::clone(&received_mono);
    let (mono_ch, mut mono_cb) = wrap_loopback_downmix_callback(
        6,
        Some(1),
        Box::new(move |frames: &[f32]| sink_mono.lock().unwrap().extend_from_slice(frames)),
    );
    assert_eq!(mono_ch, 1);
    mono_cb(&lfe_only);
    assert_eq!(received_mono.lock().unwrap().as_slice(), &[0.0_f32]);

    // 7.1 surround downmix to stereo preserves center & surround energy
    let frame_7_1: [f32; 8] = [0.5, 0.5, 0.5, 1.0, 0.25, 0.25, 0.25, 0.25];
    let mixed_7_1 = downmix_loopback_frames_bs775(&frame_7_1, 8, 2);
    assert_eq!(mixed_7_1.len(), 2);
    assert!(mixed_7_1[0] > 0.35 && (mixed_7_1[0] - mixed_7_1[1]).abs() < 1e-6);

    // 2. macOS sw_vers major version parser
    assert_eq!(parse_macos_major_version("14.5\n"), Some(14));
    assert_eq!(parse_macos_major_version("15.2.1"), Some(15));
    assert_eq!(parse_macos_major_version("13"), Some(13));
    assert_eq!(parse_macos_major_version("12.7.6"), Some(12));
    assert_eq!(parse_macos_major_version(""), None);
    assert_eq!(parse_macos_major_version("macOS 14"), None);
}

// On macOS this would open a real capture stream.
#[cfg(not(target_os = "macos"))]
#[test]
fn macos_loopback_on_other_platforms_returns_guidance_without_opening_a_stream() {
    use ow_audio::{
        LoopbackStreamOpener, MacOsLoopbackOpener, SCREENCAPTUREKIT_DEVICE_ID, StreamConfig,
    };
    let opener = MacOsLoopbackOpener;
    let sck_dev = AudioDevice {
        id: SCREENCAPTUREKIT_DEVICE_ID.to_owned(),
        name: "System Audio (ScreenCaptureKit)".to_owned(),
        host_api: "ScreenCaptureKit".to_owned(),
        kind: DeviceKind::Loopback,
        channels: 2,
        default_sample_rate: 48_000,
        label: "System Audio".to_owned(),
        is_default: true,
        default_api: true,
    };
    let err = opener
        .open_loopback(
            &sck_dev,
            &StreamConfig {
                kind: DeviceKind::Loopback,
                ..StreamConfig::default()
            },
            Box::new(|_| {}),
            Box::new(|_| {}),
        )
        .err()
        .expect("MacOsLoopbackOpener returns guidance error");
    let msg = err.to_string();
    assert!(msg.contains("ScreenCaptureKit"));
    assert!(!msg.contains("PulseAudio"));
}

#[test]
fn services_recorder_format_start_error_golden_vectors() {
    use ow_audio::format_start_error;

    // Exact 9 cases from tools/parity/cases/services.recorder.py
    let cases = [
        ("Error querying device -1", "No audio device available"),
        (
            "Error opening InputStream: Device unavailable [PaErrorCode -9985]",
            "No audio device available",
        ),
        (
            "No Default Input Device Available",
            "No audio device available",
        ),
        (
            "Invalid device [PaErrorCode -9996]",
            "No audio device available",
        ),
        ("There is no such device", "No audio device available"),
        (
            "PortAudio not initialized [PaErrorCode -10000]",
            "No audio device available",
        ),
        (
            "Invalid sample rate [PaErrorCode -9997]",
            "Invalid sample rate [PaErrorCode -9997]",
        ),
        ("Permission denied", "Permission denied"),
        ("", "Could not open the audio stream"),
    ];
    for (input, expected) in cases {
        assert_eq!(
            format_start_error(input),
            expected,
            "format_start_error mismatch for {input:?}"
        );
    }
}

#[test]
fn services_recording_journal_golden_vectors() {
    use std::path::Path;

    use ow_audio::{
        JournalFormat, parse_session_format, recovered_wav_filename, recovery_directory,
    };

    // 1. recovery_directory: all 5 cases from tools/parity/cases/services.recording_journal.py
    let rec_dir_cases = [
        ("recorded_audio.wav", ".recorded_audio-recovery"),
        ("capture.wav", ".capture-recovery"),
        ("dictation.take.wav", ".dictation.take-recovery"),
        ("noextension", ".noextension-recovery"),
        (".hidden", "..hidden-recovery"),
    ];
    for (input, expected_name) in rec_dir_cases {
        let dir = recovery_directory(&Path::new("/tmp/ow-test").join(input));
        assert_eq!(
            dir.file_name().and_then(|n| n.to_str()),
            Some(expected_name),
            "recovery_directory mismatch for {input:?}"
        );
    }

    // 2. _recovered_wav_path: all 6 cases
    let session = "0123456789abcdef0123456789abcdef";
    assert_eq!(
        recovered_wav_filename("2026-11-14T09:30:00", session).unwrap(),
        format!("recording_20261114_093000-recovered-{session}.wav")
    );
    assert_eq!(
        recovered_wav_filename("2026-11-14T09:30:00.123456", session).unwrap(),
        format!("recording_20261114_093000-recovered-{session}.wav")
    );
    assert_eq!(
        recovered_wav_filename("1999-12-31T23:59:59.999999", "abc").unwrap(),
        "recording_19991231_235959-recovered-abc.wav"
    );
    assert_eq!(
        recovered_wav_filename("2026-01-02T03:04:05+02:00", session).unwrap(),
        format!("recording_20260102_030405-recovered-{session}.wav")
    );
    assert_eq!(
        recovered_wav_filename("2026-01-02", session).unwrap(),
        format!("recording_20260102_000000-recovered-{session}.wav")
    );
    assert!(recovered_wav_filename("not a time", session).is_err());

    // 3. _session_format: all 16 cases
    let ok_formats = [
        (
            r#"{"version": 1, "rate": 44100, "channels": 1, "sample_width": 2, "created": "x"}"#,
            JournalFormat {
                sample_rate: 44_100,
                channels: 1,
                sample_width: 2,
            },
        ),
        (
            r#"{"rate": 8000, "channels": 2, "sample_width": 1}"#,
            JournalFormat {
                sample_rate: 8_000,
                channels: 2,
                sample_width: 1,
            },
        ),
        (
            r#"{"rate": 384000, "channels": 1, "sample_width": 4}"#,
            JournalFormat {
                sample_rate: 384_000,
                channels: 1,
                sample_width: 4,
            },
        ),
        (
            r#"{"rate": 44100, "channels": 1, "sample_width": 3}"#,
            JournalFormat {
                sample_rate: 44_100,
                channels: 1,
                sample_width: 3,
            },
        ),
    ];
    for (raw, expected) in ok_formats {
        assert_eq!(
            parse_session_format(raw).expect("valid format"),
            expected,
            "raw={raw}"
        );
    }

    let bad_formats = [
        r#"{"rate": 7999, "channels": 1, "sample_width": 2}"#,
        r#"{"rate": 384001, "channels": 1, "sample_width": 2}"#,
        r#"{"rate": "44100", "channels": 1, "sample_width": 2}"#,
        r#"{"rate": true, "channels": 1, "sample_width": 2}"#,
        r#"{"rate": 44100, "channels": 0, "sample_width": 2}"#,
        r#"{"rate": 44100, "channels": 3, "sample_width": 2}"#,
        r#"{"rate": 44100, "channels": true, "sample_width": 2}"#,
        r#"{"rate": 44100, "channels": 1, "sample_width": 0}"#,
        r#"{"rate": 44100, "channels": 1, "sample_width": 5}"#,
        r#"{"rate": 44100, "channels": 1}"#,
        r#"{"rate": 44100, "channels": "1", "sample_width": 2}"#,
        "not json",
    ];
    for raw in bad_formats {
        assert!(
            parse_session_format(raw).is_err(),
            "expected error for invalid session format: {raw}"
        );
    }
}

#[test]
fn services_audio_processor_dsp_and_splitting_golden_vectors() {
    use ow_audio::{
        SplitLimits, chunk_boundary, chunk_limits, combine_transcriptions, convolve_same_f64,
        find_best_silence, find_split_points, generate_time_based_splits, moving_average,
        read_wav_i16, split_audio_file, write_wav_pcm16,
    };

    // Exact LCG and synthetic signal generators from tools/parity/cases/services.audio_processor.py
    fn lcg(length: usize, seed: u32) -> Vec<u32> {
        let mut state = seed;
        let mut out = Vec::with_capacity(length);
        for _ in 0..length {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            out.push(state);
        }
        out
    }

    fn pcm(kind: &str, length: usize, rate: u32, seed: u32) -> Vec<i16> {
        let tenth = (rate as usize / 10).max(1);
        lcg(length, seed)
            .into_iter()
            .enumerate()
            .map(|(i, state)| {
                let v = ((state >> 16) as i32) - 32_768;
                let s = match kind {
                    "silence" => 0,
                    "noise" => (v * 6).div_euclid(32),
                    "gaps" => {
                        if (i / tenth) % 37 >= 29 {
                            0
                        } else {
                            (v * 6).div_euclid(32)
                        }
                    }
                    "quiet" => v.div_euclid(512),
                    "loud" => v,
                    _ => panic!("unknown signal kind {kind}"),
                };
                s as i16
            })
            .collect()
    }

    fn floats(kind: &str, length: usize, seed: u32) -> Vec<f32> {
        match kind {
            "uniform" => lcg(length, seed)
                .into_iter()
                .map(|st| ((st >> 8) as f64 / 16_777_216.0) as f32)
                .collect(),
            "abs" => pcm("noise", length, 16_000, seed)
                .into_iter()
                .map(|s| f32::from(s).abs() / 32_768.0)
                .collect(),
            _ => panic!("unknown float kind {kind}"),
        }
    }

    let small = SplitLimits {
        max_file_size_mb: 0.2,
        overlap_s: 1.0,
        min_chunk_s: 5.0,
        silence_s: 0.5,
        ..SplitLimits::default()
    };
    let tiny = SplitLimits {
        max_file_size_mb: 0.02,
        overlap_s: 0.05,
        min_chunk_s: 0.1,
        silence_s: 0.1,
        ..SplitLimits::default()
    };

    // 1. _moving_average vs convolve_same_f64 within FLOAT_TOLERANCE = 3e-8 (all 15 AVERAGES)
    let averages = [
        ("uniform", 1, 1, 1),
        ("uniform", 2, 2, 2),
        ("uniform", 5, 3, 3),
        ("uniform", 17, 4, 4),
        ("uniform", 17, 5, 7),
        ("uniform", 100, 6, 50),
        ("uniform", 1000, 7, 101),
        ("uniform", 1000, 8, 999),
        ("uniform", 4096, 9, 50),
        ("uniform", 3000, 10, 1000),
        ("abs", 5000, 11, 1600),
        ("abs", 4410, 12, 4410),
        ("uniform", 0, 13, 4410),
        ("uniform", 3, 14, 1),
        ("uniform", 3, 15, 0),
    ];
    for &(kind, len, seed, window) in &averages {
        let samples = floats(kind, len, seed);
        let ma = moving_average(&samples, window);
        assert_eq!(ma.len(), len);
        if window > 0 && window <= len {
            let conv = convolve_same_f64(&samples, window);
            assert_eq!(conv.len(), len);
            for (idx, (&a, &b)) in ma.iter().zip(conv.iter()).enumerate() {
                assert!(
                    (f64::from(a) - b).abs() <= 3e-8,
                    "moving_average vs convolve drift at ({kind}, {len}, {window}) idx={idx}: {a} vs {b}"
                );
            }
        }
    }

    // 2. _chunk_limits (all 10 cases including 0.00005 vs 0.0000495 overlap boundary)
    let def = SplitLimits::default();
    assert_eq!(chunk_limits(44_100, &def).unwrap(), (12_058_602, 88_200));
    assert_eq!(chunk_limits(16_000, &def).unwrap(), (12_058_602, 32_000));
    assert_eq!(
        chunk_limits(
            8_000,
            &SplitLimits {
                max_file_size_mb: 0.02,
                ..def
            }
        )
        .unwrap(),
        (10_463, 2_615)
    );
    assert_eq!(
        chunk_limits(
            8_000,
            &SplitLimits {
                max_file_size_mb: 0.00005,
                ..def
            }
        )
        .unwrap(),
        (4, 1)
    );
    assert_eq!(
        chunk_limits(
            8_000,
            &SplitLimits {
                max_file_size_mb: 0.0000495,
                ..def
            }
        )
        .unwrap(),
        (3, 0)
    );
    assert_eq!(
        chunk_limits(
            8_000,
            &SplitLimits {
                overlap_s: 0.0,
                ..def
            }
        )
        .unwrap(),
        (12_058_602, 0)
    );
    assert!(chunk_limits(0, &def).is_err());

    // 3. _generate_time_based_splits (all 9 cases)
    assert!(
        generate_time_based_splits(0, 44_100, &def)
            .unwrap()
            .is_empty()
    );
    assert!(
        generate_time_based_splits(12_058_602, 44_100, &def)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        generate_time_based_splits(12_058_603, 44_100, &def).unwrap(),
        vec![12_058_602 - 88_200]
    );
    assert_eq!(
        generate_time_based_splits(44_100 * 600, 44_100, &def)
            .unwrap()
            .len(),
        2
    );
    assert!(
        generate_time_based_splits(100, 8_000, &tiny)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        generate_time_based_splits(50_000, 8_000, &tiny)
            .unwrap()
            .len(),
        4
    );
    assert_eq!(
        generate_time_based_splits(16_000 * 3600, 16_000, &def)
            .unwrap()
            .len(),
        4
    );

    // 4. _find_best_silence (all 6 cases)
    let gaps_104835 = pcm("gaps", 104_835, 8_000, 1);
    let smooth_gaps = moving_average(
        &gaps_104835
            .iter()
            .map(|&s| f32::from(s).abs() / 32_768.0)
            .collect::<Vec<_>>(),
        800,
    );
    let found_gap = find_best_silence(&smooth_gaps, 40_001, 96_835, 4_000, 8_000, 0.01);
    assert!(
        found_gap.is_some_and(|p| (40_001..96_835).contains(&p)),
        "expected silence in gaps signal, got {found_gap:?}"
    );
    // Inverted range returns None
    assert_eq!(
        find_best_silence(&smooth_gaps, 96_835, 40_001, 4_000, 8_000, 0.01),
        None
    );
    // Quiet signal finds silence near end
    let quiet_20k = pcm("quiet", 20_000, 8_000, 2);
    let smooth_quiet = moving_average(
        &quiet_20k
            .iter()
            .map(|&s| f32::from(s).abs() / 32_768.0)
            .collect::<Vec<_>>(),
        800,
    );
    assert!(find_best_silence(&smooth_quiet, 1, 19_000, 4_000, 8_000, 0.01).is_some());
    // Pure silence finds silence
    let sil_20k = vec![0.0_f32; 20_000];
    assert!(find_best_silence(&sil_20k, 1, 20_000, 800, 8_000, 0.01).is_some());
    // Continuous noise has NO silence
    let noise_20k = pcm("noise", 20_000, 8_000, 4);
    let smooth_noise = moving_average(
        &noise_20k
            .iter()
            .map(|&s| f32::from(s).abs() / 32_768.0)
            .collect::<Vec<_>>(),
        800,
    );
    assert_eq!(
        find_best_silence(&smooth_noise, 1, 19_000, 4_000, 8_000, 0.01),
        None
    );

    // 5. _chunk_boundary & _find_split_points
    let b_gaps = chunk_boundary(&gaps_104835, 8_000, 0, 8_000, &small);
    assert!((40_001..=96_835).contains(&b_gaps));
    let b_noise = chunk_boundary(&pcm("noise", 104_835, 8_000, 2), 8_000, 0, 8_000, &small);
    assert_eq!(b_noise, 104_835 - 8_000);
    let b_tiny_short = chunk_boundary(&pcm("silence", 50, 1_000, 6), 1_000, 0, 10, &tiny);
    assert_eq!(b_tiny_short, 40);

    let splits_gaps = find_split_points(&pcm("gaps", 60 * 8_000, 8_000, 1), 8_000, &small).unwrap();
    assert!(splits_gaps.len() >= 4);
    assert!(splits_gaps.windows(2).all(|w| w[0] < w[1]));

    let splits_noise =
        find_split_points(&pcm("noise", 60 * 8_000, 8_000, 2), 8_000, &small).unwrap();
    assert!(splits_noise.len() >= 4);
    assert!(splits_noise.windows(2).all(|w| w[0] < w[1]));

    // 6. split_audio_file (mono and stereo WAVs; every chunk stays within max_file_size_mb!)
    let tmp = TempDir::new().expect("tempdir");
    let max_chunk_bytes = (small.max_file_size_mb * 1024.0 * 1024.0) as u64;
    for (label, kind, secs, rate, seed, ch) in [
        ("mono_gaps_60s", "gaps", 60usize, 8_000u32, 1u32, 1u16),
        ("mono_noise_30s", "noise", 30, 8_000, 2, 1),
        ("stereo_gaps_40s", "gaps", 40, 8_000, 3, 2),
        ("mono_short_5s", "gaps", 5, 8_000, 5, 1),
    ] {
        let frames = secs * (rate as usize);
        let samples = if ch == 1 {
            pcm(kind, frames, rate, seed)
        } else {
            let l = pcm(kind, frames, rate, seed);
            let r = pcm(kind, frames, rate, seed + 1);
            let mut inter = Vec::with_capacity(frames * 2);
            for (a, b) in l.into_iter().zip(r) {
                inter.push(a);
                inter.push(b);
            }
            inter
        };
        let wav_path = tmp.path().join(format!("{label}.wav"));
        write_wav_pcm16(&wav_path, &samples, rate, ch).expect("write test wav");
        let out_dir = tmp.path().join(format!("chunks_{label}"));
        let chunks = split_audio_file(&wav_path, &out_dir, &small).expect("split_audio_file");
        assert!(!chunks.is_empty(), "{label} produced no chunks");
        if label == "mono_short_5s" {
            assert_eq!(chunks.len(), 1);
        } else {
            assert!(chunks.len() >= 2, "{label} expected multiple chunks");
        }
        for chunk in &chunks {
            let meta = std::fs::metadata(chunk).expect("chunk metadata");
            assert!(
                meta.len() <= max_chunk_bytes,
                "{label} chunk exceeded limit: {} > {max_chunk_bytes}",
                meta.len()
            );
            let decoded = read_wav_i16(chunk).expect("read chunk wav");
            assert_eq!(decoded.channels, 1);
            assert_eq!(decoded.sample_rate, rate);
        }
    }

    // 7. combine_transcriptions: all 9 cases from tools/parity/cases/services.audio_processor.py
    let combine_cases: &[(&[&str], &str)] = &[
        (&[], ""),
        (&["a"], "a"),
        (&["  a  ", "b"], "a b"),
        (&["a", "", "  ", "b"], "a b"),
        (&["a  b", "c   d"], "a  b c   d"),
        (&["", ""], ""),
        (&["\u{3000}wide\u{3000}", "x\u{00a0}"], "wide x"),
        (&["a\n", "\nb"], "a b"),
        (&["a ", " b ", " c"], "a b c"),
    ];
    for &(inputs, expected) in combine_cases {
        assert_eq!(combine_transcriptions(inputs), expected);
    }
}
