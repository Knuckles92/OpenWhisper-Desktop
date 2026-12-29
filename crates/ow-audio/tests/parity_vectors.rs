//! Parity golden-vector tests for `ow-audio`.
//!
//! Mirrors `tools/parity/cases/services.wav_metadata.py`,
//! `tools/parity/cases/av.resample16k.py`, `tools/parity/cases/ui_qt.utils.loudness.py`,
//! `WindowSplitter`, and `RecordingJournal` discard/recovery contracts
//! (`a13-rule-dictation-no-journal`).

use std::f64::consts::PI;
use std::fs::{self, OpenOptions};
use std::time::Duration;

use ow_audio::dsp::{
    LEVEL_HISTOGRAM_MIN_DB, RIBBON_SAMPLES, SincResampler, TARGET_SAMPLE_RATE_HZ, VoiceRibbonMeter,
    WINDOW_MAX_SAMPLES, WINDOW_MIN_SAMPLES, WINDOW_SPLIT_BLOCK_SAMPLES, WindowSplitter,
    block_level_db_f32, block_level_db_i16, f32_to_i16, level_to_height, split_point,
};
use ow_audio::journal::{
    JournalConfig, JournalFormat, RecordingJournal, recover_incomplete_sessions, recovery_directory,
};
use ow_audio::wav::{
    BEXT_SIZE, ORIGINATOR, SOFTWARE, WavOrigination, append_origination,
    append_origination_to_file_with_limit, is_mono_pcm16, probe_wav_header, read_bext_origination,
    read_bext_originator, read_info_icrd, read_info_isft, write_wav_16k_mono_i16,
};
use tempfile::TempDir;

fn build_riff_wav(format_fields: &[u8], before_format: &[u8], data: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(b"WAVE");
    body.extend_from_slice(before_format);
    body.extend_from_slice(b"fmt ");
    body.extend_from_slice(&(format_fields.len() as u32).to_le_bytes());
    body.extend_from_slice(format_fields);
    body.extend_from_slice(b"data");
    body.extend_from_slice(&(data.len() as u32).to_le_bytes());
    body.extend_from_slice(data);

    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

fn fmt_chunk(tag: u16, channels: u16, bits: u16) -> Vec<u8> {
    let block = channels * (bits / 8);
    let rate = 44_100_u32;
    let byte_rate = rate * u32::from(block);
    let mut out = Vec::with_capacity(16);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out
}

#[test]
fn wav_list_info_and_602_byte_bext_metadata_parity() {
    assert_eq!(BEXT_SIZE, 602);
    let tmp = TempDir::new().expect("tempdir");

    // Standard 16kHz mono PCM16 WAV stamped with LIST INFO + 602-byte bext
    let wav_path = tmp.path().join("sample.wav");
    let pcm: Vec<i16> = (0..320).map(|i| (i as i16).wrapping_mul(37)).collect();
    write_wav_16k_mono_i16(&wav_path, &pcm).expect("write wav");

    let orig = WavOrigination::with_date_time("2026-09-19", "13:05:07");
    append_origination(&wav_path, &orig).expect("append origination");

    assert_eq!(
        read_info_icrd(&wav_path).expect("icrd").as_deref(),
        Some("2026-09-19")
    );
    assert_eq!(
        read_info_isft(&wav_path).expect("isft").as_deref(),
        Some(SOFTWARE)
    );
    assert_eq!(
        read_bext_origination(&wav_path).expect("bext orig"),
        Some(("2026-09-19".to_owned(), "13:05:07".to_owned()))
    );
    assert_eq!(
        read_bext_originator(&wav_path)
            .expect("bext originator")
            .as_deref(),
        Some(ORIGINATOR)
    );

    // Verify raw RIFF header size and exact 602-byte bext payload length
    let bytes = fs::read(&wav_path).expect("read stamped wav");
    let riff_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    assert_eq!(riff_size, bytes.len() - 8);
    let bext_pos = bytes
        .windows(4)
        .position(|w| w == b"bext")
        .expect("bext chunk present");
    let bext_len = u32::from_le_bytes([
        bytes[bext_pos + 4],
        bytes[bext_pos + 5],
        bytes[bext_pos + 6],
        bytes[bext_pos + 7],
    ]) as usize;
    assert_eq!(bext_len, 602);

    // Odd-length trailing 8-bit PCM gets padded before LIST INFO (wav_metadata.py _ODD_8BIT case)
    let odd_path = tmp.path().join("odd8.wav");
    let odd_bytes = build_riff_wav(&fmt_chunk(1, 1, 8), &[], &[0x80, 0x81, 0x7f]);
    fs::write(&odd_path, &odd_bytes).expect("write odd8");
    append_origination(&odd_path, &orig).expect("append to odd8");
    assert_eq!(
        read_bext_origination(&odd_path).expect("odd8 bext"),
        Some(("2026-09-19".to_owned(), "13:05:07".to_owned()))
    );

    // RIFF size ceiling error leaves original file untouched
    let limit_path = tmp.path().join("limit.wav");
    write_wav_16k_mono_i16(&limit_path, &pcm).expect("write limit wav");
    let before = fs::read(&limit_path).expect("read before");
    let mut f = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&limit_path)
        .expect("open");
    assert!(append_origination_to_file_with_limit(&mut f, &orig, before.len() as u64).is_err());
    drop(f);
    assert_eq!(fs::read(&limit_path).expect("read after"), before);

    // Golden is_mono_pcm16 cases from tools/parity/cases/services.wav_metadata.py
    let mut junk = Vec::from(&b"JUNK"[..]);
    junk.extend_from_slice(&3_u32.to_le_bytes());
    junk.extend_from_slice(b"abc\x00");

    let mut extensible = fmt_chunk(0xFFFE, 1, 16);
    extensible.extend_from_slice(&[0u8; 24]);

    let mut data_before_fmt = Vec::from(&b"RIFF"[..]);
    data_before_fmt.extend_from_slice(&20_u32.to_le_bytes());
    data_before_fmt.extend_from_slice(b"WAVEdata");
    data_before_fmt.extend_from_slice(&0_u32.to_le_bytes());

    let cases: Vec<(&str, Vec<u8>, bool)> = vec![
        (
            "pcm_mono_16",
            build_riff_wav(&fmt_chunk(1, 1, 16), &[], &[0; 16]),
            true,
        ),
        (
            "pcm_mono_16_with_junk",
            build_riff_wav(&fmt_chunk(1, 1, 16), &junk, &[0; 16]),
            true,
        ),
        (
            "stereo_16",
            build_riff_wav(&fmt_chunk(1, 2, 16), &[], &[0; 16]),
            false,
        ),
        (
            "mono_8",
            build_riff_wav(&fmt_chunk(1, 1, 8), &[], &[0; 16]),
            false,
        ),
        (
            "mono_24",
            build_riff_wav(&fmt_chunk(1, 1, 24), &[], &[0; 16]),
            false,
        ),
        (
            "float_32",
            build_riff_wav(&fmt_chunk(3, 1, 32), &[], &[0; 16]),
            false,
        ),
        (
            "extensible",
            build_riff_wav(&extensible, &[], &[0; 16]),
            false,
        ),
        (
            "mp3_tag",
            build_riff_wav(&fmt_chunk(0x55, 1, 16), &[], &[0; 16]),
            false,
        ),
        (
            "truncated",
            build_riff_wav(&fmt_chunk(1, 1, 16), &[], &[0; 16])[..30].to_vec(),
            false,
        ),
        ("ogg", [b"OggS".as_slice(), &[0u8; 60]].concat(), false),
        ("empty", Vec::new(), false),
        ("data_before_fmt", data_before_fmt, false),
    ];
    for (label, payload, expected) in cases {
        let p = tmp.path().join(format!("{label}.wav"));
        fs::write(&p, payload).expect("write case");
        assert_eq!(
            is_mono_pcm16(&p),
            expected,
            "is_mono_pcm16 failed for {label}"
        );
    }
}

#[test]
fn resampler_16k_frequency_duration_and_chunk_invariance() {
    fn sine(freq: f64, rate: u32, secs: f64) -> Vec<f32> {
        let n = (f64::from(rate) * secs).round() as usize;
        (0..n)
            .map(|i| (2.0 * PI * freq * (i as f64) / f64::from(rate)).sin() as f32 * 0.5)
            .collect()
    }
    fn dft_mag(samples: &[f32], rate: u32, freq: f64) -> f64 {
        let (mut re, mut im) = (0.0_f64, 0.0_f64);
        for (i, &s) in samples.iter().enumerate() {
            let a = 2.0 * PI * freq * (i as f64) / f64::from(rate);
            re += f64::from(s) * a.cos();
            im -= f64::from(s) * a.sin();
        }
        2.0 * (re * re + im * im).sqrt() / (samples.len() as f64)
    }

    for src_rate in [44_100_u32, 48_000, 16_000] {
        let input = sine(440.0, src_rate, 1.0);

        let mut single = SincResampler::to_16khz(src_rate).expect("resampler");
        let mut out_single = single.push_f32(&input);
        out_single.extend_from_slice(&single.flush_f32());

        // Exact duration accuracy: 1.0 s at 16 kHz = 16000 samples (+/- 2 samples)
        assert!(
            (out_single.len() as isize - TARGET_SAMPLE_RATE_HZ as isize).abs() <= 2,
            "rate {src_rate} produced {} samples",
            out_single.len()
        );

        // Dominant frequency accuracy: 440 Hz peak vs neighbor frequencies
        let interior = &out_single[400..out_single.len() - 400];
        let at_440 = dft_mag(interior, TARGET_SAMPLE_RATE_HZ, 440.0);
        let at_220 = dft_mag(interior, TARGET_SAMPLE_RATE_HZ, 220.0);
        let at_880 = dft_mag(interior, TARGET_SAMPLE_RATE_HZ, 880.0);
        assert!(at_440 > 0.45, "rate {src_rate}: 440 Hz mag {at_440}");
        assert!(at_220 < 0.02, "rate {src_rate}: 220 Hz leak {at_220}");
        assert!(at_880 < 0.02, "rate {src_rate}: 880 Hz leak {at_880}");

        // Streaming chunk-size invariance (bit-identical to single-shot)
        let mut chunked = SincResampler::to_16khz(src_rate).expect("resampler");
        let mut out_chunked = Vec::new();
        for piece in input.chunks(313) {
            out_chunked.extend_from_slice(&chunked.push_f32(piece));
        }
        out_chunked.extend_from_slice(&chunked.flush_f32());
        assert_eq!(
            out_single, out_chunked,
            "chunk invariance failed for {src_rate}"
        );
    }

    // Round-half-to-even PCM16 parity (NumPy/Python convention)
    assert_eq!(f32_to_i16(0.5 / 32768.0), 0);
    assert_eq!(f32_to_i16(1.5 / 32768.0), 2);
    assert_eq!(f32_to_i16(2.5 / 32768.0), 2);
    assert_eq!(f32_to_i16(-1.5 / 32768.0), -2);
}

#[test]
fn loudness_dbfs_golden_vectors_and_voice_ribbon_clamping() {
    // Golden vectors from tools/parity/cases/ui_qt.utils.loudness.py
    assert_eq!(level_to_height(0.0), 0.0);
    assert_eq!(level_to_height(-0.5), 0.0);
    assert_eq!(level_to_height(1e-9), 0.0);
    assert_eq!(level_to_height(0.0005), 0.0);
    assert!((level_to_height(0.001) - 0.0).abs() < 1e-12); // -60 dBFS floor
    assert!(level_to_height(0.001_000_01) > 0.0);
    assert!((level_to_height(0.251_188_643_150_958) - 1.0).abs() < 1e-9); // -12 dBFS ceiling
    assert_eq!(level_to_height(0.26), 1.0);
    assert_eq!(level_to_height(1.0), 1.0);
    assert_eq!(level_to_height(2.0), 1.0);
    assert_eq!(level_to_height(f64::INFINITY), 1.0);
    assert_eq!(level_to_height(f64::NAN), 1.0);
    assert_eq!(level_to_height(f64::NEG_INFINITY), 0.0);

    // dBFS floor on silence and -6.02 dBFS on 0.5 amplitude
    assert_eq!(block_level_db_f32(&[]), LEVEL_HISTOGRAM_MIN_DB);
    assert_eq!(block_level_db_i16(&[0; 160]), LEVEL_HISTOGRAM_MIN_DB);
    assert!((block_level_db_f32(&[0.5; 160]) - (-6.020_599_913_279_624)).abs() < 1e-6);

    // VoiceRibbonMeter step clamping, instant attack, exponential release, 100-slot history
    let mut ribbon = VoiceRibbonMeter::new();
    assert_eq!(ribbon.history().len(), RIBBON_SAMPLES);
    ribbon.hear(0.5); // maps to height 1.0
    ribbon.advance(0.0); // ignored
    ribbon.advance(-0.1); // ignored
    ribbon.advance(f64::NAN); // ignored
    assert_eq!(ribbon.shown(), 0.0);

    ribbon.advance(0.05); // instant attack to 1.0
    assert!((ribbon.shown() - 1.0).abs() < 1e-9);

    ribbon.hear(0.0);
    ribbon.advance(0.06); // 1 release time constant => exp(-1) ~ 0.3679
    assert!((ribbon.shown() - (-1.0_f64).exp()).abs() < 1e-6);

    for v in ribbon.history().into_iter().chain(ribbon.bars(16)) {
        assert!((0.0..=1.0).contains(&v), "bar value out of [0,1]: {v}");
    }
}

#[test]
fn window_splitter_cuts_at_quietest_block_independent_of_chunking() {
    // 32 seconds of speech with a quiet 100ms pause at 26.5 s (block index 25 in [24s, 30s))
    let total = 32 * TARGET_SAMPLE_RATE_HZ as usize;
    let mut audio = vec![0.4_f32; total];
    let quiet_start = WINDOW_MIN_SAMPLES + 25 * WINDOW_SPLIT_BLOCK_SAMPLES;
    audio[quiet_start..quiet_start + WINDOW_SPLIT_BLOCK_SAMPLES].fill(0.001);

    let expected_cut = WINDOW_MIN_SAMPLES + 26 * WINDOW_SPLIT_BLOCK_SAMPLES;
    assert_eq!(split_point(&audio), expected_cut);
    assert!((WINDOW_MIN_SAMPLES..=WINDOW_MAX_SAMPLES).contains(&expected_cut));

    // Single push vs small chunks produce identical window boundaries
    let mut single = WindowSplitter::new();
    let mut w_single = single.push_f32(&audio);
    if let Some(tail) = single.finish() {
        w_single.push(tail);
    }

    let mut chunked = WindowSplitter::new();
    let mut w_chunked = Vec::new();
    for piece in audio.chunks(4096) {
        w_chunked.extend(chunked.push_f32(piece));
    }
    if let Some(tail) = chunked.finish() {
        w_chunked.push(tail);
    }

    assert_eq!(w_single.len(), 2);
    assert_eq!(w_single[0].samples.len(), expected_cut);
    assert_eq!(w_single[1].samples.len(), total - expected_cut);
    assert_eq!(w_single, w_chunked);
}

#[test]
fn recording_journal_discard_and_crash_recovery_parity() {
    let tmp = TempDir::new().expect("tempdir");
    let out_wav = tmp.path().join("recorded_audio.wav");
    let rec_root = recovery_directory(&out_wav);

    // 1. Discarded journal leaves no recoverable directory (a13-rule-dictation-no-journal)
    let discarded = RecordingJournal::start(
        JournalConfig {
            recovery_root: rec_root.clone(),
            format: JournalFormat::default(),
            queue_blocks: 64,
            segment_max_bytes: 4096,
            checkpoint_interval: Duration::from_millis(50),
            finish_timeout: Duration::from_secs(5),
        },
        None,
    )
    .expect("start discarded journal");
    let discarded_dir = discarded.directory().to_path_buf();
    assert!(discarded.append_i16(&vec![1234_i16; 1600]));
    discarded.discard().expect("discard");
    assert!(!discarded_dir.exists());

    // 2. Preserved (interrupted) journal is recovered into a valid stamped WAV
    let preserved = RecordingJournal::start(
        JournalConfig {
            recovery_root: rec_root.clone(),
            format: JournalFormat::default(),
            queue_blocks: 64,
            segment_max_bytes: 2048,
            checkpoint_interval: Duration::from_millis(50),
            finish_timeout: Duration::from_secs(5),
        },
        None,
    )
    .expect("start preserved journal");
    let expected_samples: Vec<i16> = (0..3200).map(|i| ((i * 19) % 10_000) as i16).collect();
    assert!(preserved.append_i16(&expected_samples));
    let preserved_dir = preserved.close_preserve().expect("close_preserve");
    assert!(preserved_dir.exists());

    // 3. Active locked session is skipped during recovery
    let active = RecordingJournal::start(
        JournalConfig {
            recovery_root: rec_root.clone(),
            format: JournalFormat::default(),
            queue_blocks: 64,
            segment_max_bytes: 4096,
            checkpoint_interval: Duration::from_millis(50),
            finish_timeout: Duration::from_secs(5),
        },
        None,
    )
    .expect("start active journal");
    assert!(active.append_i16(&vec![555_i16; 800]));

    let recovered_dest = tmp.path().join("recovered");
    let sessions = recover_incomplete_sessions(&rec_root, &recovered_dest).expect("recover");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].num_frames, expected_samples.len() as u64);
    let hdr = probe_wav_header(&sessions[0].wav_path).expect("probe recovered wav");
    assert!(hdr.is_mono_pcm16);
    assert_eq!(hdr.sample_rate, TARGET_SAMPLE_RATE_HZ);
    assert_eq!(hdr.num_frames, expected_samples.len() as u64);
    assert_eq!(
        read_info_isft(&sessions[0].wav_path)
            .expect("isft")
            .as_deref(),
        Some(SOFTWARE)
    );

    active.discard().expect("cleanup active");
}
