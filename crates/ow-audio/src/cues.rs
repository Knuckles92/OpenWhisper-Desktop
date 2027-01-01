//! Short, non-blocking recording and delivery sounds.

use std::collections::HashMap;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use tracing::debug;

use crate::player::{AudioPlaybackBackend, PlaybackSamples};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cue {
    Start,
    Finish,
    Landed,
    Cancel,
}

impl Cue {
    fn wav(self) -> &'static [u8] {
        match self {
            Self::Start => include_bytes!("../assets/start.wav"),
            Self::Finish => include_bytes!("../assets/finish.wav"),
            Self::Landed => include_bytes!("../assets/landed.wav"),
            Self::Cancel => include_bytes!("../assets/cancel.wav"),
        }
    }
}

/// Keep stream setup and teardown off the shortcut thread. One owner keeps
/// cues in order even when the output device takes a while to open.
pub struct CuePlayer {
    sender: mpsc::Sender<Cue>,
}

impl CuePlayer {
    #[must_use]
    pub fn new(backend: Arc<dyn AudioPlaybackBackend>) -> Self {
        let (sender, receiver) = mpsc::channel();
        if let Err(err) = std::thread::Builder::new()
            .name("ow-recording-sounds".into())
            .spawn(move || play_cues(backend.as_ref(), receiver))
        {
            debug!("Could not start recording sounds: {err}");
        }
        Self { sender }
    }

    pub fn play(&self, cue: Cue) {
        let _ = self.sender.send(cue);
    }
}

// Leave the audible part of the falling stop sound intact on an unusually
// fast paste. This delay applies only to audio, never to delivering the text.
const MIN_STOP_TO_LANDING: Duration = Duration::from_millis(120);

fn play_cues(backend: &dyn AudioPlaybackBackend, receiver: mpsc::Receiver<Cue>) {
    let clips: HashMap<_, _> = [Cue::Start, Cue::Finish, Cue::Landed, Cue::Cancel]
        .into_iter()
        .filter_map(|cue| decode(cue.wav()).map(|clip| (cue, clip)))
        .collect();
    let mut playing = None;
    let mut stop_started: Option<Instant> = None;
    while let Ok(mut cue) = receiver.recv() {
        if let Some(start) = stop_started.take()
            && cue == Cue::Landed
            && let Some(remaining) = MIN_STOP_TO_LANDING.checked_sub(start.elapsed())
        {
            match receiver.recv_timeout(remaining) {
                // A new recording or cancellation supersedes pending feedback.
                Ok(next) => cue = next,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
        drop(playing.take());
        let Some((samples, rate)) = clips.get(&cue) else {
            continue;
        };
        match backend.start_stream(PlaybackSamples::Pcm(Arc::clone(samples)), *rate, 1, 0) {
            Ok(handle) => {
                playing = Some(handle);
                if cue == Cue::Finish {
                    stop_started = Some(Instant::now());
                }
            }
            Err(err) => debug!("Could not play a recording sound: {err}"),
        }
    }
}

/// The bundled cues are all mono 16-bit WAV files.
fn decode(wav: &[u8]) -> Option<(Arc<Vec<f32>>, u32)> {
    let reader = hound::WavReader::new(wav).ok()?;
    let rate = reader.spec().sample_rate;
    let samples = reader
        .into_samples::<i16>()
        .map(|s| s.map(|s| f32::from(s) / 32_768.0))
        .collect::<Result<_, _>>()
        .ok()?;
    Some((Arc::new(samples), rate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::FakePlaybackBackend;

    #[test]
    fn each_cue_plays_in_order_and_cuts_off_the_last() {
        let speakers = Arc::new(FakePlaybackBackend::default());
        let cues = CuePlayer::new(speakers.clone());
        let sequence = [Cue::Start, Cue::Finish, Cue::Landed, Cue::Cancel];
        for (i, cue) in sequence.into_iter().enumerate() {
            cues.play(cue);
            let deadline = Instant::now() + Duration::from_secs(2);
            while speakers.records().len() <= i {
                assert!(Instant::now() < deadline, "missing {cue:?}");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let played = speakers.records();
        assert_eq!(played.len(), sequence.len());
        for (record, cue) in played.iter().zip(sequence) {
            let (samples, rate) = decode(cue.wav()).unwrap();
            assert_eq!(record.total_frames, samples.len() as u64);
            assert_eq!(record.sample_rate, rate);
            assert!(samples.len() > 1_000);
            assert_eq!(record.stopped, cue != Cue::Cancel);
        }
        assert_ne!(Cue::Finish.wav(), Cue::Landed.wav());
    }

    #[test]
    fn restarting_during_a_fast_finish_supersedes_the_pending_landing() {
        let speakers = FakePlaybackBackend::default();
        let (tx, rx) = mpsc::channel();
        for cue in [Cue::Finish, Cue::Landed, Cue::Start] {
            tx.send(cue).unwrap();
        }
        drop(tx);
        play_cues(&speakers, rx);
        let played = speakers.records();
        assert_eq!(played.len(), 2);
        assert_eq!(
            played[1].total_frames,
            decode(Cue::Start.wav()).unwrap().0.len() as u64
        );
    }
}
