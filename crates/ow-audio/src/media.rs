//! Read upload headers and decode files incrementally for speech recognition.
//! Keep the local working set independent of recording length. The cloud
//! engine has its own size limits and overlap policy.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::{
    AudioWindow, SincResampler, TARGET_SAMPLE_RATE_HZ, WindowSplitter, wav::probe_wav_header,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct MediaInfo {
    pub duration_sec: f64,
    pub sample_rate: u32,
    pub channels: u16,
    pub file_size_bytes: u64,
}

fn media_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
        .stdin(Stdio::null())
        .args(["-v", "error", "-protocol_whitelist", "file,pipe"]);
    // A recording can also arrive from a paired host. Reject playlist and
    // manifest demuxers that could resolve references outside the staged file.
    command.args(["-format_whitelist", "wav,mp3,mov,mp4,m4a,3gp,3g2,mj2,ogg,flac,aac,asf,matroska,webm,amr,aiff,caf,ape,au,wv,ac3,eac3"]);
    command
}

pub const MISSING_FFMPEG: &str = "This format needs FFmpeg. Add its bin folder to PATH or set OPENWHISPER_FFMPEG to the full executable path, then restart RustyWhisper. You can also choose a PCM WAV file.";

/// Standalone metadata probes do not require a decoder.
pub fn probe_media(path: &Path, ffprobe: Option<&Path>) -> Result<MediaInfo, String> {
    probe_for_upload(path, ffprobe, true)
}

/// Check local decode readiness while staging an upload. Native WAV requires neither executable.
pub fn probe_for_upload(
    path: &Path,
    ffprobe: Option<&Path>,
    can_decode_compressed: bool,
) -> Result<MediaInfo, String> {
    let metadata = path.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() {
        return Err("Select a local recording.".into());
    }
    let file_size_bytes = metadata.len();
    if let Ok(info) = probe_wav_header(path) {
        return Ok(MediaInfo {
            duration_sec: info.duration_secs,
            sample_rate: info.sample_rate,
            channels: info.channels,
            file_size_bytes,
        });
    }
    if !can_decode_compressed {
        return Err(MISSING_FFMPEG.into());
    }
    let out = media_command(ffprobe.ok_or("FFprobe unavailable.")?)
        .args([
            "-select_streams",
            "a:0",
            "-show_entries",
            "stream=sample_rate,channels,duration:format=duration",
            "-of",
            "json",
            "-i",
        ])
        .arg(path)
        .output()
        .map_err(|e| e.to_string())?;
    let data: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    let stream = &data["streams"][0];
    let rate = stream["sample_rate"]
        .as_str()
        .and_then(|s| s.parse::<u32>().ok());
    let channels = stream["channels"]
        .as_u64()
        .and_then(|n| u16::try_from(n).ok());
    let duration = [&stream["duration"], &data["format"]["duration"]]
        .into_iter()
        .find_map(|v| {
            v.as_str()?
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && *n > 0.)
        });
    match (rate, channels, duration) {
        (Some(sample_rate), Some(channels), Some(duration_sec))
            if out.status.success() && sample_rate > 0 && channels > 0 =>
        {
            Ok(MediaInfo {
                duration_sec,
                sample_rate,
                channels,
                file_size_bytes,
            })
        }
        _ => Err("Could not read the audio header.".into()),
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum DecodeMode {
    SpeechWindows,
    CloudUpload,
}

/// Every callback owns just its window. A failed callback stops the decoder,
/// including a running FFmpeg child, without publishing the partial tail.
pub fn decode_media(
    path: &Path,
    ffmpeg: Option<&Path>,
    mode: DecodeMode,
    canceled: impl Fn() -> bool,
    mut emit: impl FnMut(AudioWindow) -> Result<(), String>,
) -> Result<f64, String> {
    if !path.is_file() {
        return Err("Select a local recording.".into());
    }
    let mut splitter = WindowSplitter::new();
    let mut whole = Vec::new();
    let mut count = 0usize;
    let mut push = |samples: &[f32]| {
        if canceled() {
            return Err("File transcription canceled.".into());
        }
        count += samples.len();
        match mode {
            DecodeMode::CloudUpload => whole.extend_from_slice(samples),
            DecodeMode::SpeechWindows => {
                for window in splitter.push_f32(samples) {
                    emit(window)?;
                }
            }
        }
        Ok(())
    };
    if let Ok(mut reader) = hound::WavReader::open(path) {
        let spec = reader.spec();
        let channels = usize::from(spec.channels);
        if channels == 0 || !(1000..=768000).contains(&spec.sample_rate) {
            return Err("Invalid WAV channels or sample rate.".into());
        }
        if spec.sample_format == hound::SampleFormat::Int
            && spec.bits_per_sample == 16
            && spec.channels == 1
            && spec.sample_rate == TARGET_SAMPLE_RATE_HZ
        {
            // Hound leaves the reader at the start of the data chunk. Limit the
            // stream to the declared samples so BEXT / LIST tags never become audio.
            let bytes = u64::from(reader.len()) * 2;
            let mut pcm = reader.into_inner().take(bytes);
            read_pcm16(&mut pcm, push)?;
            if pcm.limit() != 0 {
                return Err("Truncated WAV recording.".into());
            }
        } else {
            let mut resampler =
                SincResampler::to_16khz(spec.sample_rate).map_err(|e| e.to_string())?;
            let mut mono = Vec::with_capacity(4096);
            let mut frames = |samples: &mut dyn Iterator<Item = Result<f32, hound::Error>>| {
                while let Some(sample) = samples.next() {
                    let mut sum = f64::from(sample.map_err(|e| e.to_string())?);
                    for _ in 1..channels {
                        sum += f64::from(
                            samples
                                .next()
                                .ok_or("Incomplete WAV frame.")?
                                .map_err(|e| e.to_string())?,
                        );
                    }
                    mono.push((sum / channels as f64) as f32);
                    if mono.len() == 4096 {
                        push(&resampler.push_f32(&mono))?;
                        mono.clear();
                    }
                }
                push(&resampler.push_f32(&mono))?;
                push(&resampler.flush_f32())
            };
            match spec.sample_format {
                hound::SampleFormat::Float => frames(&mut reader.samples::<f32>())?,
                hound::SampleFormat::Int => {
                    let scale = 2f32.powi(1 - i32::from(spec.bits_per_sample));
                    frames(&mut reader.samples::<i32>().map(|s| s.map(|v| v as f32 * scale)))?;
                }
            }
        }
    } else {
        let decoder = ffmpeg.ok_or(MISSING_FFMPEG)?;
        decode_compressed(decoder, path, push)?;
    }
    if canceled() {
        return Err("File transcription canceled.".into());
    }
    if count == 0 {
        return Err("This file contains no audio samples.".into());
    }
    if mode == DecodeMode::CloudUpload {
        emit(AudioWindow {
            start_secs: 0.,
            samples: whole,
        })?;
    } else if let Some(tail) = splitter.finish() {
        emit(tail)?;
    }
    Ok(count as f64 / f64::from(TARGET_SAMPLE_RATE_HZ))
}

fn decode_compressed(
    decoder: &Path,
    path: &Path,
    push: impl FnMut(&[f32]) -> Result<(), String>,
) -> Result<(), String> {
    let mut child = media_command(decoder)
        .args(["-nostdin", "-i"])
        .arg(path)
        .args([
            "-map", "0:a:0", "-vn", "-ac", "1", "-ar", "16000", "-f", "s16le", "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Could not start FFmpeg: {e}"))?;
    let result = match child.stdout.take() {
        Some(mut stdout) => read_pcm16(&mut stdout, push),
        None => Err("FFmpeg output unavailable.".into()),
    };
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    result?;
    if !status.success() {
        return Err(format!(
            "FFmpeg could not decode this recording ({status})."
        ));
    }
    Ok(())
}

fn read_pcm16(
    input: &mut impl Read,
    mut push: impl FnMut(&[f32]) -> Result<(), String>,
) -> Result<(), String> {
    let mut buffer = [0u8; 16384];
    let mut samples = Vec::with_capacity(buffer.len() / 2);
    let mut carry = 0;
    loop {
        let read = input
            .read(&mut buffer[carry..])
            .map_err(|e| e.to_string())?;
        if read == 0 {
            return if carry == 0 {
                Ok(())
            } else {
                Err("Truncated PCM sample.".into())
            };
        }
        let len = carry + read;
        samples.clear();
        samples.extend(
            buffer[..len]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.),
        );
        push(&samples)?;
        carry = len % 2;
        buffer[0] = buffer[len - 1];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wav::{read_wav_as_16k_mono_f32, write_wav_pcm16};

    #[test]
    fn pcm_reader_skips_trailing_metadata_and_refuses_truncation() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("tagged.wav");
        write_wav_pcm16(&path, &[1, -2, 3], 16000, 1).unwrap();
        let len = path.metadata().unwrap().len();
        crate::wav::append_origination(&path, &crate::wav::WavOrigination::now()).unwrap();
        let mut samples = vec![];
        decode_media(
            &path,
            None,
            DecodeMode::SpeechWindows,
            || false,
            |part| {
                samples.extend(part.samples);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(samples, crate::dsp::pcm_i16_to_f32(&[1, -2, 3]));
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(len - 2)
            .unwrap();
        assert!(
            decode_media(&path, None, DecodeMode::SpeechWindows, || false, |_| Ok(())).is_err()
        );
    }

    #[test]
    fn missing_tools_only_block_compressed_audio_without_a_decoder() {
        let temp = tempfile::tempdir().unwrap();
        let wav = temp.path().join("sample.wav");
        write_wav_pcm16(&wav, &[1, -2, 3], 16000, 1).unwrap();
        assert_eq!(probe_for_upload(&wav, None, false).unwrap().channels, 1);
        let mp3 = temp.path().join("compressed.mp3");
        std::fs::write(&mp3, b"ID3").unwrap();
        assert_eq!(
            probe_for_upload(&mp3, None, true).unwrap_err(),
            "FFprobe unavailable."
        );
        assert_eq!(
            probe_for_upload(&mp3, None, false).unwrap_err(),
            MISSING_FFMPEG
        );
        assert_eq!(
            decode_media(&mp3, None, DecodeMode::SpeechWindows, || false, |_| Ok(())).unwrap_err(),
            MISSING_FFMPEG
        );
    }

    #[test]
    fn stereo_resampling_is_independent_of_block_size() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("stereo.wav");
        let samples: Vec<_> = (0..53419)
            .flat_map(|i| [i as i16, (i * 3) as i16])
            .collect();
        write_wav_pcm16(&path, &samples, 44100, 2).unwrap();
        let info = probe_media(&path, None).unwrap();
        assert_eq!((info.sample_rate, info.channels), (44100, 2));
        let mut decoded = Vec::new();
        let duration = decode_media(
            &path,
            None,
            DecodeMode::SpeechWindows,
            || false,
            |window| {
                decoded.extend(window.samples);
                Ok(())
            },
        )
        .unwrap();
        assert!((duration - info.duration_sec).abs() <= 1. / 16000.);
        let reference = read_wav_as_16k_mono_f32(&path).unwrap();
        assert_eq!(decoded.len(), reference.len());
        assert!(decoded.iter().zip(reference).all(|(a, b)| *a == b));
    }

    #[test]
    fn long_recording_splits_on_quiet_sections_preserving_all_samples() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("long.wav");
        let mut samples = vec![3000; 67 * 16000];
        samples[26 * 16000..26 * 16000 + 1600].fill(0);
        write_wav_pcm16(&path, &samples, 16000, 1).unwrap();
        let mut sizes = Vec::new();
        let duration = decode_media(
            &path,
            None,
            DecodeMode::SpeechWindows,
            || false,
            |window| {
                assert_eq!(
                    window.start_secs,
                    sizes.iter().sum::<usize>() as f64 / 16000.
                );
                sizes.push(window.samples.len());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(duration, 67.);
        assert_eq!(
            sizes,
            [26 * 16000 + 1600, 24 * 16000 + 1600, 17 * 16000 - 3200]
        );
        let mut calls = 0;
        decode_media(
            &path,
            None,
            DecodeMode::CloudUpload,
            || false,
            |window| {
                calls += 1;
                assert_eq!(window.samples.len(), samples.len());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(calls, 1);
        let canceled = std::cell::Cell::new(false);
        let mut delivered = 0;
        let result = decode_media(
            &path,
            None,
            DecodeMode::SpeechWindows,
            || canceled.get(),
            |_| {
                delivered += 1;
                canceled.set(true);
                Ok(())
            },
        );
        assert!(result.is_err());
        assert_eq!(delivered, 1);
    }

    #[test]
    #[ignore = "requires FFmpeg and FFprobe on PATH"]
    fn lossless_compressed_and_wav_windows_match() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("source.wav");
        let flac = temp.path().join("copy.flac");
        let samples: Vec<i16> = (0..(16000 * 39 + 113))
            .map(|i| (i % 8192 - 4096) as i16)
            .collect();
        write_wav_pcm16(&path, &samples, 16000, 1).unwrap();
        assert!(
            Command::new("ffmpeg")
                .args(["-v", "error", "-i"])
                .arg(&path)
                .arg(&flac)
                .status()
                .unwrap()
                .success()
        );
        let info = probe_media(&flac, Some(Path::new("ffprobe"))).unwrap();
        assert_eq!((info.sample_rate, info.channels), (16000, 1));
        let mut received = Vec::new();
        let duration = decode_media(
            &flac,
            Some(Path::new("ffmpeg")),
            DecodeMode::SpeechWindows,
            || false,
            |window| {
                received.extend(window.samples);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(duration, samples.len() as f64 / 16000.);
        assert!(received == read_wav_as_16k_mono_f32(&path).unwrap());
    }
}
