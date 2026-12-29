//! Removes what the speakers play from the microphone track.

use std::collections::VecDeque;

use ow_engine::TARGET_SAMPLE_RATE;

use crate::capture::AudioFrame;

/// Speaker audio kept to compare the microphone with. Covers a chunk and any delay around it.
const WINDOW_S: f64 = 45.0;

/// The signal processing, supplied by the app.
pub trait EchoCanceller: Send + Sync {
    /// `mic` without the echo of `speakers`, both 16 kHz and starting together. `None` when there
    /// is no echo, as with headphones, or it cannot be removed.
    fn cancel(&self, mic: &[f32], speakers: &[f32]) -> Option<Vec<f32>>;
}

/// Recent speaker audio on the meeting clock.
#[derive(Default)]
pub(crate) struct SpeakerAudio {
    frames: VecDeque<AudioFrame>,
}

impl SpeakerAudio {
    pub fn push(&mut self, frame: &AudioFrame) {
        let cutoff = frame.end_s - WINDOW_S;
        self.frames.push_back(frame.clone());
        while self.frames.front().is_some_and(|f| f.end_s < cutoff) {
            self.frames.pop_front();
        }
    }

    /// What played during `mic`, silence where nothing did, or `None` when nothing played.
    pub fn during(&self, mic: &AudioFrame) -> Option<Vec<f32>> {
        let rate = f64::from(TARGET_SAMPLE_RATE);
        let mut out = vec![0.0; mic.samples_16k.len()];
        let mut found = false;
        for frame in &self.frames {
            let offset = ((frame.start_s - mic.start_s) * rate).round() as i64;
            for (i, sample) in frame.samples_16k.iter().enumerate() {
                let at = offset + i as i64;
                if let Some(slot) = usize::try_from(at).ok().and_then(|at| out.get_mut(at)) {
                    *slot = *sample;
                    found = true;
                }
            }
        }
        found.then_some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::AudioChannel;

    fn frame(channel: AudioChannel, start_s: f64, value: f32) -> AudioFrame {
        AudioFrame {
            channel,
            samples_16k: vec![value; 16_000],
            start_s,
            end_s: start_s + 1.0,
        }
    }

    #[test]
    fn speaker_audio_lines_up_with_the_microphone() {
        let mut speakers = SpeakerAudio::default();
        let mic = frame(AudioChannel::Me, 10.0, 0.1);
        assert!(speakers.during(&mic).is_none());
        speakers.push(&frame(AudioChannel::Others, 10.5, 0.5));
        let played = speakers.during(&mic).unwrap();
        assert_eq!((played[7_999], played[8_000]), (0.0, 0.5));
        // Old audio is let go.
        speakers.push(&frame(AudioChannel::Others, 100.0, 0.5));
        assert!(speakers.during(&mic).is_none());
    }
}
