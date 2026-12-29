//! Pull a fixed number of interleaved samples per read. The audio callback
//! never opens, seeks or reads a file, and never waits for a decoder.
use super::{AudioError, AudioResult, map_hound_error};
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

type Reader = hound::WavReader<BufReader<File>>;
const BLOCK_SAMPLES: usize = 32_768;
const QUEUED_BLOCKS: usize = 3;

#[derive(Clone)]
pub struct WavSource {
    reader: Arc<Mutex<Reader>>,
    pub(super) spec: hound::WavSpec,
    pub(super) frames: u32,
}

impl WavSource {
    pub(super) fn open(path: &Path) -> AudioResult<Self> {
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(AudioError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Audio path is not a regular file.",
            )));
        }
        let reader = hound::WavReader::new(BufReader::new(file)).map_err(map_hound_error)?;
        let spec = reader.spec();
        let frames = reader.duration();
        if frames == 0 || spec.sample_rate == 0 || spec.channels == 0 {
            return Err(AudioError::InvalidFormat(
                "Empty or invalid WAV recording.".into(),
            ));
        }
        if !matches!(
            (spec.sample_format, spec.bits_per_sample),
            (hound::SampleFormat::Float, 32) | (hound::SampleFormat::Int, 8 | 16 | 24 | 32)
        ) {
            return Err(AudioError::InvalidFormat(
                "Unsupported WAV sample format.".into(),
            ));
        }
        let bytes = u64::from(reader.len()) * u64::from(spec.bits_per_sample / 8);
        if bytes.saturating_add(44) > metadata.len() {
            return Err(AudioError::InvalidFormat(
                "Incomplete WAV recording.".into(),
            ));
        }
        Ok(Self {
            reader: Arc::new(Mutex::new(reader)),
            spec,
            frames,
        })
    }

    fn read(&self, first: u32, output: &mut Vec<f32>) -> AudioResult<()> {
        let mut reader = self
            .reader
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let channels = usize::from(self.spec.channels);
        let frames = (BLOCK_SAMPLES / channels)
            .max(2)
            .min((self.frames - first) as usize);
        reader.seek(first)?;
        output.clear();
        decode(&mut reader, frames * channels, output)
    }

    pub(super) fn peaks(&self, count: usize) -> AudioResult<Vec<f32>> {
        if count == 0 {
            return Ok(Vec::new());
        }
        let mut peaks = Vec::with_capacity(count);
        let mut block = Vec::new();
        let mut base = 0;
        let ch = usize::from(self.spec.channels);
        let mut maximum = 0.0_f32;
        for bucket in 0..count {
            let edge = |i: usize| (i as u128 * self.frames as u128 / count as u128) as usize;
            let mut frame = edge(bucket);
            let end = edge(bucket + 1).max(frame + 1);
            let mut peak = 0.0_f32;
            while frame < end {
                if frame >= base + block.len() / ch {
                    self.read(frame as u32, &mut block)?;
                    base = frame;
                }
                let stop = end.min(base + block.len() / ch);
                for sample in &block[(frame - base) * ch..(stop - base) * ch] {
                    peak = peak.max(sample.abs());
                }
                frame = stop;
            }
            peaks.push(peak);
            maximum = maximum.max(peak);
        }
        if maximum > 0.0 {
            for peak in &mut peaks {
                *peak /= maximum;
            }
        }
        Ok(peaks)
    }
}

fn decode(reader: &mut Reader, n: usize, out: &mut Vec<f32>) -> AudioResult<()> {
    let spec = reader.spec();
    if spec.sample_format == hound::SampleFormat::Float {
        for sample in reader.samples::<f32>().take(n) {
            let v = sample.map_err(map_hound_error)?;
            out.push(if v.is_finite() { v.clamp(-1., 1.) } else { 0. });
        }
    } else {
        let scale = 1.0 / (1u32 << (spec.bits_per_sample - 1)) as f32;
        for sample in reader.samples::<i32>().take(n) {
            out.push(sample.map_err(map_hound_error)? as f32 * scale);
        }
    }
    if out.len() != n {
        return Err(AudioError::InvalidFormat("Short WAV read.".into()));
    }
    Ok(())
}

/// Short bundled cues are already PCM. A loaded WAV holds its original open
/// file across pauses and seeks, even when a remote cache entry is replaced.
#[derive(Clone)]
pub enum PlaybackSamples {
    Pcm(Arc<Vec<f32>>),
    /// Hold the output open in silence until the loopback stream is listening.
    Cued(Arc<Vec<f32>>, Arc<std::sync::atomic::AtomicBool>),
    Wav(WavSource),
}

impl PlaybackSamples {
    pub(super) fn frames(&self, channels: u16) -> u64 {
        match self {
            Self::Pcm(pcm) | Self::Cued(pcm, _) => (pcm.len() / usize::from(channels)) as u64,
            Self::Wav(wav) => u64::from(wav.frames),
        }
    }
}

pub(super) enum Window {
    Pcm(Arc<Vec<f32>>),
    Buffered(Buffered),
}

pub(super) struct Buffered {
    base: usize,
    samples: Vec<f32>,
    ready: mpsc::Receiver<Vec<f32>>,
    recycle: mpsc::SyncSender<Vec<f32>>,
}

impl Window {
    pub(super) fn new(samples: PlaybackSamples, first: u64) -> AudioResult<Self> {
        let wav = match samples {
            PlaybackSamples::Pcm(data) | PlaybackSamples::Cued(data, _) => {
                return Ok(Self::Pcm(data));
            }
            PlaybackSamples::Wav(wav) => wav,
        };
        let channels = usize::from(wav.spec.channels);
        let mut initial = Vec::with_capacity(BLOCK_SAMPLES);
        wav.read(first as u32, &mut initial)?;
        let (send, ready) = mpsc::sync_channel(QUEUED_BLOCKS);
        let (recycle, buffers) = mpsc::sync_channel(QUEUED_BLOCKS);
        // Every block includes the last frame of its predecessor. Linear
        // interpolation can always use adjacent frames in the same buffer.
        let mut end = first as u32 + (initial.len() / channels) as u32;
        if end < wav.frames {
            for _ in 0..QUEUED_BLOCKS {
                recycle
                    .send(Vec::with_capacity(initial.len()))
                    .expect("new queue");
            }
            thread::Builder::new()
                .name("ow-wav-prefetch".into())
                .spawn(move || {
                    while end < wav.frames {
                        let Ok(mut block) = buffers.recv() else { break };
                        let start = end - 1;
                        if let Err(err) = wav.read(start, &mut block) {
                            tracing::warn!(%err, "WAV read failed during playback");
                            break;
                        }
                        end = start + (block.len() / channels) as u32;
                        if send.send(block).is_err() {
                            break;
                        }
                    }
                })?;
        }
        Ok(Self::Buffered(Buffered {
            base: first as usize * channels,
            samples: initial,
            ready,
            recycle,
        }))
    }

    pub(super) fn prepare(
        &mut self,
        last_frame: usize,
        channels: usize,
    ) -> Result<(), mpsc::TryRecvError> {
        if let Self::Buffered(cache) = self {
            while last_frame * channels >= cache.base + cache.samples.len() {
                let block = cache.ready.try_recv()?;
                cache.base += cache.samples.len() - channels;
                let old = std::mem::replace(&mut cache.samples, block);
                let _ = cache.recycle.try_send(old);
            }
        }
        Ok(())
    }

    #[inline]
    pub(super) fn get(&self, index: usize) -> f32 {
        match self {
            Self::Pcm(pcm) => pcm[index],
            Self::Buffered(cache) => cache.samples[index - cache.base],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AudioPlayer, FakePlaybackBackend, WaveformPeaks, write_wav_pcm16};

    #[test]
    fn streamed_blocks_have_exact_samples_and_peak_buckets() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("stereo.wav");
        let pcm: Vec<_> = (0..BLOCK_SAMPLES * 9 + 6)
            .map(|i| (i * 101) as i16)
            .collect();
        write_wav_pcm16(&path, &pcm, 44100, 2).unwrap();
        let wav = WavSource::open(&path).unwrap();
        let expected: Vec<_> = pcm.iter().map(|&s| f32::from(s) / 32768.).collect();
        for count in [0, 1, 97, pcm.len()] {
            assert_eq!(
                WaveformPeaks::compute(&path, count).unwrap(),
                WaveformPeaks::from_samples(&expected, 44100, 2, count)
            );
        }
        for start in [0, 23, pcm.len() / 2 - 2] {
            let mut window = Window::new(PlaybackSamples::Wav(wav.clone()), start as u64).unwrap();
            for frame in start..pcm.len() / 2 - 1 {
                loop {
                    match window.prepare(frame + 1, 2) {
                        Ok(()) => break,
                        Err(mpsc::TryRecvError::Empty) => thread::yield_now(),
                        Err(e) => panic!("premature end {e}"),
                    }
                }
                for (offset, &sample) in expected[frame * 2..frame * 2 + 4].iter().enumerate() {
                    assert_eq!(window.get(frame * 2 + offset), sample);
                }
            }
        }
    }

    #[test]
    #[ignore = "creates a large temporary WAV"]
    fn seek_past_256_mib_without_reading_the_prefix() {
        use std::io::{Seek, SeekFrom, Write};
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("large.wav");
        let frames = 9_000 * 16_000_u32;
        let size = frames * 2;
        let mut file = File::create(&path).unwrap();
        file.write_all(b"RIFF").unwrap();
        file.write_all(&(36 + size).to_le_bytes()).unwrap();
        file.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data")
            .unwrap();
        file.write_all(&size.to_le_bytes()).unwrap();
        file.seek(SeekFrom::Start(44 + u64::from(size) - 2))
            .unwrap();
        file.write_all(&16384_i16.to_le_bytes()).unwrap();
        drop(file);
        let backend = Arc::new(FakePlaybackBackend::new());
        let player = AudioPlayer::with_backend(backend.clone());
        let state = player.load_and_play(&path, 0).unwrap();
        assert_eq!(state.duration_ms, 9_000_000);
        player.seek(8_999_999).unwrap();
        assert_eq!(
            backend.records().last().unwrap().start_frame,
            u64::from(frames) - 16
        );
        let wav = WavSource::open(&path).unwrap();
        let head = Window::new(PlaybackSamples::Wav(wav.clone()), 0).unwrap();
        let Window::Buffered(head) = head else {
            panic!()
        };
        assert_eq!(head.samples.len(), BLOCK_SAMPLES);
        let tail = Window::new(PlaybackSamples::Wav(wav), u64::from(frames) - 16).unwrap();
        assert_eq!(tail.get(frames as usize - 1), 0.5);
    }
}
