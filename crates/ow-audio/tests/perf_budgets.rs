//! Non-interactive performance budget benchmarks for `ow-audio` (`tools/perf/budgets.json`).
//!
//! Benchmarks the 30-second dictation stop pipeline:
//! - `dictation_stop_journal_ms`: final journal append + `finish()` fsync
//! - `dictation_stop_wav_save_ms`: atomic WAV export + OpenWhisper LIST INFO / bext metadata
//! - `dictation_stop_convert_ms`: reading WAV as 16 kHz mono f32 + `WindowSplitter` windowing
//! - `dictation_stop_overhead_ms`: total stop-to-16kHz-windows latency (p50)

use std::time::Instant;

use ow_audio::{
    JournalConfig, JournalFormat, RecordingJournal, TARGET_SAMPLE_RATE_HZ, WavOrigination,
    WindowSplitter, read_wav_as_16k_mono_f32, write_wav_atomic_with_origination,
};
use tempfile::tempdir;

fn percentile(sorted: &[f64], p: f64) -> f64 {
    assert!(!sorted.is_empty());
    let idx = (((sorted.len() - 1) as f64) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn stats_ms(samples: &mut [f64]) -> (f64, f64) {
    samples.sort_by(|a, b| a.total_cmp(b));
    (percentile(samples, 0.50), percentile(samples, 0.95))
}

#[test]
fn perf_budgets_dictation_stop_30s_pipeline() {
    // 30 s mono speech-like signal at 48 kHz (matching `bench_dictation_overhead.py` stop case).
    const CAPTURE_RATE: u32 = 48_000;
    const DURATION_S: usize = 30;
    const TOTAL_SAMPLES: usize = (CAPTURE_RATE as usize) * DURATION_S;
    const CHUNK_SAMPLES: usize = 4_800; // 100 ms per chunk

    let signal_f32: Vec<f32> = (0..TOTAL_SAMPLES)
        .map(|i| {
            let t = i as f64 / f64::from(CAPTURE_RATE);
            let env = if (i / 24_000) % 4 == 3 { 0.01 } else { 0.25 };
            ((2.0 * std::f64::consts::PI * 220.0 * t).sin() * env) as f32
        })
        .collect();
    let signal_i16: Vec<i16> = signal_f32
        .iter()
        .map(|&s| (s.clamp(-1.0, 1.0) * 32_767.0).round() as i16)
        .collect();

    let tmp = tempdir().expect("tmp");
    let iterations = if cfg!(debug_assertions) { 3 } else { 7 };

    let mut journal_ms = Vec::with_capacity(iterations);
    let mut wav_save_ms = Vec::with_capacity(iterations);
    let mut convert_ms = Vec::with_capacity(iterations);
    let mut total_ms = Vec::with_capacity(iterations);

    // 1 warm-up iteration + measured iterations.
    for iter in 0..=iterations {
        let wav_path = tmp.path().join(format!("stop_{iter}.wav"));
        let mut cfg = JournalConfig::for_output_file(&wav_path);
        cfg.format = JournalFormat {
            sample_rate: CAPTURE_RATE,
            channels: 1,
            sample_width: 2,
        };
        let mut journal = RecordingJournal::start(cfg, None).expect("start journal");

        // Pre-write first 29.9 s as if recorded during active dictation.
        let pre_end = TOTAL_SAMPLES - CHUNK_SAMPLES;
        for chunk in signal_i16[..pre_end].chunks(CHUNK_SAMPLES) {
            assert!(journal.append_i16(chunk), "journal pre-append");
        }

        let t_total = Instant::now();

        // 1. Final journal write + drain/fsync at stop.
        let t_journal = Instant::now();
        assert!(journal.append_i16(&signal_i16[pre_end..]), "final append");
        assert!(journal.finish(None), "journal finish");
        let dt_journal = t_journal.elapsed().as_secs_f64() * 1000.0;

        // 2. Atomic WAV export with OpenWhisper origination chunks.
        let t_wav = Instant::now();
        let pcm_bytes = journal
            .read_from(0)
            .expect("read journal")
            .expect("committed bytes");
        let pcm_i16: Vec<i16> = pcm_bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| i16::from_le_bytes(c))
            .collect();
        write_wav_atomic_with_origination(
            &wav_path,
            &pcm_i16,
            CAPTURE_RATE,
            1,
            Some(&WavOrigination::with_date_time("2026-10-21", "14:32:05")),
        )
        .expect("write wav");
        let dt_wav = t_wav.elapsed().as_secs_f64() * 1000.0;

        // 3. Resample/read to 16 kHz mono f32 & split into transcription windows.
        let t_conv = Instant::now();
        let pcm_16k = read_wav_as_16k_mono_f32(&wav_path).expect("read 16k");
        assert!(
            (pcm_16k.len() as isize - (TARGET_SAMPLE_RATE_HZ as isize * DURATION_S as isize)).abs()
                < 64,
            "expected ~480000 16kHz samples, got {}",
            pcm_16k.len()
        );
        let mut splitter = WindowSplitter::new();
        let mut windows = splitter.push_f32(&pcm_16k);
        if let Some(last) = splitter.finish() {
            windows.push(last);
        }
        assert!(!windows.is_empty());
        let dt_conv = t_conv.elapsed().as_secs_f64() * 1000.0;

        let dt_total = t_total.elapsed().as_secs_f64() * 1000.0;
        journal.discard().expect("discard journal");

        if iter > 0 {
            journal_ms.push(dt_journal);
            wav_save_ms.push(dt_wav);
            convert_ms.push(dt_conv);
            total_ms.push(dt_total);
        }
    }

    let (j_p50, j_p95) = stats_ms(&mut journal_ms);
    let (w_p50, w_p95) = stats_ms(&mut wav_save_ms);
    let (c_p50, c_p95) = stats_ms(&mut convert_ms);
    let (t_p50, t_p95) = stats_ms(&mut total_ms);

    eprintln!(
        "[PERF] dictation_stop_30s: overhead p50={t_p50:.3}ms p95={t_p95:.3}ms | journal p50={j_p50:.3}ms p95={j_p95:.3}ms | wav_save p50={w_p50:.3}ms p95={w_p95:.3}ms | convert p50={c_p50:.3}ms p95={c_p95:.3}ms"
    );

    #[cfg(not(debug_assertions))]
    {
        assert!(
            t_p50 < 500.0,
            "dictation_stop_overhead_ms release p50 regressed: {t_p50:.3} ms"
        );
    }
    #[cfg(debug_assertions)]
    {
        assert!(
            t_p50 < 5_000.0,
            "dictation_stop_overhead_ms debug p50 regressed: {t_p50:.3} ms"
        );
    }
}
