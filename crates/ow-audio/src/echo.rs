//! Optional dictation echo cancellation. Capture only the default render endpoint,
//! keep the reference in memory and process after the microphone has stopped.
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use aec3::{nodes::audio::AudioFormat, pipelines::linear};
use rustfft::{FftPlanner, num_complex::Complex32};

use crate::{AudioBackend, DeviceKind, SincResampler, StreamConfig, dsp};

const RATE: usize = 16_000;
const FRAME: usize = RATE / 100;
const HEADROOM_MS: i32 = 15;
// Same reference duration as the Python 128 MiB cap at 48 kHz mono PCM16.
const MAX_SAMPLES: usize = 128 * 1024 * 1024 / 6;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EchoStatus {
    Off,
    Unavailable,
    Quiet,
    Uncorrelated,
    Applied { lag_ms: f32, reduction_db: f32 },
}

pub(crate) struct ReferenceCapture {
    stop: mpsc::Sender<()>,
    samples: mpsc::Receiver<Vec<f32>>,
}

impl ReferenceCapture {
    pub fn start(backend: Arc<dyn AudioBackend>) -> Option<Self> {
        let (stop, command) = mpsc::channel();
        let (output, samples) = mpsc::channel();
        let started = Instant::now();
        std::thread::Builder::new()
            .name("ow-echo-reference".into())
            .spawn(move || {
                let (tx, rx) = mpsc::sync_channel(128);
                let failed = Arc::new(std::sync::atomic::AtomicBool::new(false));
                use std::sync::atomic::Ordering;
                // A macOS tap can fail to start while ScreenCaptureKit or a
                // configured virtual input is available for the same mix.
                let mut candidates = vec![None];
                if cfg!(target_os = "macos")
                    && let Ok(devices) = backend.list_loopback_devices()
                    && devices
                        .first()
                        .is_some_and(|d| crate::backend::macos_native_mix(&d.id))
                {
                    candidates = crate::backend::ranked_candidates(&[], &devices, &[])
                        .into_iter()
                        .map(|d| Some(d.id))
                        .collect();
                }
                let stream = candidates.into_iter().find_map(|device_id| {
                    let overflow = failed.clone();
                    let error = failed.clone();
                    let tx = tx.clone();
                    let config = StreamConfig {
                        kind: DeviceKind::Loopback,
                        device_id,
                        preferred_sample_rate: None,
                        preferred_channels: None,
                    };
                    match backend.open_capture(
                        &config,
                        Box::new(move |frames| {
                            if tx.try_send((started.elapsed(), frames.to_vec())).is_err() {
                                overflow.store(true, Ordering::Relaxed);
                            }
                        }),
                        Box::new(move |_| error.store(true, Ordering::Relaxed)),
                    ) {
                        Ok(stream) => Some(stream),
                        Err(err) => {
                            tracing::warn!("Echo reference unavailable: {err}");
                            None
                        }
                    }
                });
                drop(tx);
                let Some(mut stream) = stream else {
                    return;
                };
                let format = stream.format().clone();
                let Ok(mut converter) = SincResampler::new(format.sample_rate, RATE as u32) else {
                    return;
                };
                let mut reference = Vec::new();
                let mut consume = |(elapsed, block): (Duration, Vec<f32>)| {
                    let mono = dsp::downmix_bs775_to_mono_f32(&block, format.channels);
                    let start = (elapsed.as_secs_f64() * RATE as f64) as usize;
                    let start =
                        start.saturating_sub(mono.len() * RATE / format.sample_rate as usize);
                    // WASAPI can omit entire silence intervals. Keep short callback jitter
                    // out of the alignment and fill longer gaps with silence.
                    if start > MAX_SAMPLES || reference.len() > MAX_SAMPLES {
                        return false;
                    }
                    if start > reference.len() + RATE * 120 / 1000 {
                        reference.resize(start, 0.);
                    }
                    reference.extend(converter.push_f32(&mono));
                    true
                };
                loop {
                    match command.try_recv() {
                        Ok(()) => break,
                        Err(mpsc::TryRecvError::Disconnected) => return,
                        Err(mpsc::TryRecvError::Empty) => {}
                    }
                    if failed.load(Ordering::Relaxed) {
                        return;
                    }
                    match rx.recv_timeout(Duration::from_millis(20)) {
                        Ok(block) => {
                            if !consume(block) {
                                return;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                stream.stop();
                for block in rx.try_iter() {
                    if !consume(block) {
                        return;
                    }
                }
                if !failed.load(Ordering::Relaxed) {
                    reference.extend(converter.flush_f32());
                    let _ = output.send(reference);
                }
            })
            .ok()?;
        Some(Self { stop, samples })
    }

    pub fn finish(self, mic: &mut Vec<i16>) -> EchoStatus {
        let _ = self.stop.send(());
        let Ok(reference) = self.samples.recv_timeout(Duration::from_millis(1500)) else {
            return EchoStatus::Unavailable;
        };
        // Keep the untouched microphone buffer if DSP fails.
        let result = std::panic::catch_unwind(|| cancel(mic, reference));
        match result {
            Ok(Ok((clean, status))) => {
                *mic = clean;
                status
            }
            Ok(Err(status)) => status,
            Err(_) => EchoStatus::Unavailable,
        }
    }
}

/// `mic` without the echo of `reference`, both 16 kHz mono and starting together. `None` when
/// there is no echo to remove, as with headphones, or it cannot be removed.
#[must_use]
pub fn remove_echo(mic: &[i16], reference: Vec<f32>) -> Option<Vec<i16>> {
    // The original audio is kept if the processing fails.
    let result = std::panic::catch_unwind(|| cancel(mic, reference));
    let (clean, _) = result.ok()?.ok()?;
    Some(clean)
}

fn power(samples: &[f32]) -> f32 {
    samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32
}

fn active_range(reference: &[f32], seconds: usize) -> std::ops::Range<usize> {
    let len = reference.len().min(seconds * RATE);
    let start = (0..=reference.len() - len)
        .step_by(RATE)
        .max_by_key(|&i| power(&reference[i..i + len]).to_bits())
        .unwrap_or_default();
    start..start + len
}

// GCC-PHAT estimates the acoustic delay independently of playback volume.
// Positive lag means the speaker signal reached the mic after the reference.
fn estimate_lag(mic: &[f32], reference: &[f32]) -> Option<isize> {
    let range = active_range(reference, 15);
    let n = range.len();
    if n < RATE / 4 {
        return None;
    }
    let size = (n * 2).next_power_of_two();
    let mut planner = FftPlanner::new();
    let fft = planner.plan_fft_forward(size);
    let spectrum = |signal: &[f32]| {
        let samples = &signal[range.clone()];
        let mean = samples.iter().sum::<f32>() / n as f32;
        let mut bins = vec![Complex32::default(); size];
        for (bin, &sample) in bins.iter_mut().zip(samples) {
            bin.re = sample - mean;
        }
        fft.process(&mut bins);
        bins
    };
    let mut cross = spectrum(mic);
    let mut peak = 0.0_f32;
    for (x, y) in cross.iter_mut().zip(spectrum(reference)) {
        *x *= y.conj();
        peak = peak.max(x.norm());
    }
    if peak <= 1e-12 {
        return None;
    }
    for x in &mut cross {
        *x /= x.norm().max(peak * 1e-6);
    }
    planner.plan_fft_inverse(size).process(&mut cross);
    let low = -((RATE / 4).min(n - 1) as isize);
    let high = (RATE / 2).min(n - 1) as isize;
    let mut values: Vec<_> = (low..=high)
        .map(|lag| cross[lag.rem_euclid(size as isize) as usize].re.abs())
        .collect();
    let (index, &best) = values
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))?;
    let middle = values.len() / 2;
    let median = *values.select_nth_unstable_by(middle, f32::total_cmp).1;
    values.iter_mut().for_each(|v| *v = (*v - median).abs());
    let mad = *values.select_nth_unstable_by(middle, f32::total_cmp).1;
    // Same robust score as the original. Leave headphone and unrelated audio alone.
    (best - median >= 12.0 * 1.4826 * mad.max(1e-9)).then_some(low + index as isize)
}

fn cancel(mic: &[i16], mut reference: Vec<f32>) -> Result<(Vec<i16>, EchoStatus), EchoStatus> {
    if mic.len() > MAX_SAMPLES {
        return Err(EchoStatus::Unavailable);
    }
    reference.resize(mic.len(), 0.);
    if power(&reference) < 10f32.powf(-6.5) {
        return Err(EchoStatus::Quiet);
    }
    let near = dsp::pcm_i16_to_f32(mic);
    let lag = estimate_lag(&near, &reference).ok_or(EchoStatus::Uncorrelated)?;
    let shift = lag - HEADROOM_MS as isize * RATE as isize / 1000;
    if shift > 0 {
        reference.rotate_right(shift as usize);
        reference[..shift as usize].fill(0.);
    } else {
        let left = shift.unsigned_abs().min(reference.len());
        reference.rotate_left(left);
        reference[mic.len() - left..].fill(0.);
    }
    let format = AudioFormat::ten_ms(RATE as u32, 1);
    let mut processor = linear::builder(format, format)
        .initial_delay_ms(HEADROOM_MS)
        .enable_noise_suppression(false)
        .enable_gain_controller2(false)
        .enable_post_filter(false)
        .build()
        .map_err(|_| EchoStatus::Unavailable)?;
    let mut process = |far: &[f32], near: &[f32]| {
        let mut input = [0.; FRAME];
        let mut render = [0.; FRAME];
        let mut out = [0.; FRAME];
        input[..near.len()].copy_from_slice(near);
        render[..far.len()].copy_from_slice(far);
        processor
            .handle_render_frame(&render)
            .map_err(|_| EchoStatus::Unavailable)?;
        let ready = processor
            .process_capture_frame(&input, &mut out)
            .map_err(|_| EchoStatus::Unavailable)?;
        if !ready || out.iter().any(|s| !s.is_finite()) {
            return Err(EchoStatus::Unavailable);
        }
        Ok(out)
    };
    // Learn the room response first, then flush the overlap before the real take.
    let warm = active_range(&reference, 4);
    for (far, input) in reference[warm.clone()]
        .chunks(FRAME)
        .zip(near[warm].chunks(FRAME))
    {
        process(far, input)?;
    }
    for _ in 0..10 {
        process(&[], &[])?;
    }
    let mut clean = Vec::with_capacity(mic.len());
    for (far, input) in reference.chunks(FRAME).zip(near.chunks(FRAME)) {
        let output = process(far, input)?;
        clean.extend_from_slice(&output[..input.len()]);
    }
    let reduction_db = 10. * (power(&near).max(1e-12) / power(&clean).max(1e-12)).log10();
    Ok((
        dsp::pcm_f32_to_i16(&clean),
        EchoStatus::Applied {
            lag_ms: lag as f32 / 16.,
            reduction_db,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(mut seed: u32) -> Vec<f32> {
        (0..RATE * 4 + 93)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                seed as i32 as f32 / i32::MAX as f32 * 0.24
            })
            .collect()
    }

    #[test]
    fn quiet_and_unrelated_playback_leave_headphone_audio_alone() {
        let mic = dsp::pcm_f32_to_i16(&noise(3));
        assert_eq!(cancel(&mic, vec![]), Err(EchoStatus::Quiet));
        assert_eq!(cancel(&mic, noise(72)), Err(EchoStatus::Uncorrelated));
    }

    #[test]
    fn positive_and_negative_driver_lags_are_detected() {
        let far = noise(765);
        for lag in [-800isize, 2880] {
            let mut near = far.clone();
            near.rotate_right(lag.rem_euclid(far.len() as isize) as usize);
            assert_eq!(estimate_lag(&near, &far), Some(lag));
        }
    }

    #[test]
    fn delayed_speaker_bleed_is_reduced_without_cutting_off_local_speech() {
        let reference = noise(728);
        let mut mic = vec![0.; reference.len()];
        for i in 1280..mic.len() {
            mic[i] = reference[i - 1280] * 0.4 + reference[i - 1237] * 0.05;
            if i > RATE * 3 {
                mic[i] += 0.19 * (i as f32 * 0.09).sin();
            }
        }
        let (clean, status) = cancel(&dsp::pcm_f32_to_i16(&mic), reference).unwrap();
        assert_eq!(clean.len(), mic.len());
        let out = dsp::pcm_i16_to_f32(&clean);
        let attenuation = 10. * (power(&mic[RATE..RATE * 3]) / power(&out[RATE..RATE * 3])).log10();
        println!("{status:?}, echo-only reduction {attenuation:.1} dB");
        assert!(attenuation > 10.0);
        assert!(power(&out[RATE * 3 + RATE / 2..]) > 0.004);
    }

    #[test]
    fn recorder_exports_the_recognizer_buffer_and_falls_back_if_loopback_fails() {
        use crate::{AudioRecorder, FakeAudioBackend, FakeAudioSource, RecorderConfig};
        for available in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("dictation.wav");
            let mut config = RecorderConfig::new(&path);
            config.echo_cancellation = true;
            config.end_padding_ms = 40;
            let source = noise(6)[..RATE].to_vec();
            let mut backend = FakeAudioBackend::scripted(FakeAudioSource::Samples {
                samples: source.clone(),
                sample_rate: RATE as u32,
                channels: 1,
            });
            if !available {
                backend.set_loopback_devices(vec![]);
            }
            // Scripted devices run on separate threads at maximum speed. The mic
            // can finish while the reference thread is still feeding its blocks.
            let (done, streams) = mpsc::channel();
            backend.scripted_done = Some(done);
            let mut recorder = AudioRecorder::new(Arc::new(backend), config);
            recorder.start().unwrap();
            let finished: Vec<_> = (0..=usize::from(available))
                .map(|_| streams.recv_timeout(Duration::from_secs(3)).unwrap())
                .collect();
            assert!(finished.contains(&DeviceKind::Input));
            assert_eq!(finished.contains(&DeviceKind::Loopback), available);
            let deadline = Instant::now() + Duration::from_secs(3);
            while recorder.elapsed_seconds() < 0.99 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            let result = recorder.stop_and_finalize(Some(&path)).unwrap();
            let saved = crate::read_wav_as_16k_mono_i16(&path).unwrap();
            assert_eq!(result.samples_16k.len(), RATE);
            assert_eq!(saved.len(), RATE + 640);
            assert!(saved[..RATE] == result.samples_16k);
            assert!(saved[RATE..].iter().all(|s| *s == 0));
            let output_power = power(&dsp::pcm_i16_to_f32(&result.samples_16k));
            if available {
                assert!(
                    matches!(result.echo_status, EchoStatus::Applied { .. }),
                    "{:?}",
                    result.echo_status
                );
                assert!(output_power < power(&source) * 0.2);
            } else {
                assert_eq!(result.echo_status, EchoStatus::Unavailable);
                assert!(output_power > power(&source) * 0.8);
            }
            recorder.acknowledge_recording().unwrap();
        }
    }

    #[test]
    #[ignore = "interactive"]
    fn windows_speaker_bleed_measurement() {
        use crate::{AudioRecorder, CpalAudioBackend, RecorderConfig};
        let tmp = tempfile::tempdir().unwrap();
        let mut config = RecorderConfig::new(tmp.path().join("test.wav"));
        config.echo_cancellation = true;
        let mut recorder = AudioRecorder::new(Arc::new(CpalAudioBackend::new()), config);
        recorder.start().unwrap();
        std::thread::sleep(Duration::from_secs(6));
        let result = recorder.stop_and_finalize(None).unwrap();
        recorder.discard_journal().unwrap();
        println!(
            "Mic frames: {}. Echo result: {:?}",
            result.captured_frames, result.echo_status
        );
        assert!(result.captured_frames > RATE as u64 * 4);
        assert!(!matches!(
            result.echo_status,
            EchoStatus::Off | EchoStatus::Unavailable
        ));
    }
}
