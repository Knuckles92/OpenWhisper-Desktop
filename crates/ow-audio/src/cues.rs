//! The short sounds that say a recording started, finished or was canceled.

use std::sync::{Arc, Mutex};

use tracing::debug;

use crate::player::{AudioPlaybackBackend, PlaybackHandle};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    Start,
    Finish,
    Cancel,
}

impl Cue {
    fn wav(self) -> &'static [u8] {
        match self {
            Self::Start => include_bytes!("../assets/start.wav"),
            Self::Finish => include_bytes!("../assets/finish.wav"),
            Self::Cancel => include_bytes!("../assets/cancel.wav"),
        }
    }
}

/// Plays cues, one at a time. A new cue cuts off the last.
pub struct CuePlayer {
    backend: Arc<dyn AudioPlaybackBackend>,
    playing: Mutex<Option<PlaybackHandle>>,
}

impl CuePlayer {
    #[must_use]
    pub fn new(backend: Arc<dyn AudioPlaybackBackend>) -> Self {
        Self {
            backend,
            playing: Mutex::new(None),
        }
    }

    /// Play `cue`. Opening the speakers takes a moment, so call this off the recording's thread.
    /// A cue that can't be played is not worth telling the user about.
    pub fn play(&self, cue: Cue) {
        let mut playing = self
            .playing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *playing = None;
        let Some((samples, rate)) = decode(cue.wav()) else {
            return;
        };
        match self.backend.start_stream(
            crate::player::PlaybackSamples::Pcm(Arc::new(samples)),
            rate,
            1,
            0,
        ) {
            Ok(handle) => *playing = Some(handle),
            Err(err) => debug!("Could not play a recording sound: {err}"),
        }
    }
}

/// The bundled cues are all mono 16-bit WAV files.
fn decode(wav: &[u8]) -> Option<(Vec<f32>, u32)> {
    let reader = hound::WavReader::new(wav).ok()?;
    let rate = reader.spec().sample_rate;
    let samples = reader
        .into_samples::<i16>()
        .map(|s| s.map(|s| f32::from(s) / 32_768.0))
        .collect::<Result<_, _>>()
        .ok()?;
    Some((samples, rate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::FakePlaybackBackend;

    #[test]
    fn each_cue_plays_and_cuts_off_the_last() {
        let speakers = Arc::new(FakePlaybackBackend::default());
        let cues = CuePlayer::new(speakers.clone());
        for cue in [Cue::Start, Cue::Finish, Cue::Cancel] {
            cues.play(cue);
        }
        let played = speakers.records();
        assert_eq!(played.len(), 3);
        assert!(played.iter().all(|r| r.total_frames > 1_000));
        assert_eq!(
            played.iter().map(|r| r.stopped).collect::<Vec<_>>(),
            [true, true, false]
        );
    }
}
