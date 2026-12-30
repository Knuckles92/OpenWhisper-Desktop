//! Playing saved recordings.

use super::*;

impl AppController {
    pub(super) fn emit_audio_playback(&self, st: &ow_audio::PlaybackState) {
        self.event_emitter.emit(
            "audio:playback",
            json!({
                "playing": st.playing,
                "path": st.path.as_ref().map(|p| p.display().to_string()),
                "positionMs": st.position_ms,
                "durationMs": st.duration_ms,
            }),
        );
    }

    fn resolve_audio_path(&self, raw_path: &str) -> PathBuf {
        let p = PathBuf::from(raw_path.trim());
        if p.is_absolute() || p.exists() {
            p
        } else {
            self.paths.data_dir.join(p)
        }
    }

    pub fn audio_playback_play(
        &self,
        path: &str,
        start_ms: u64,
    ) -> ControllerResult<AudioPlaybackPlayResult> {
        if self.get_dictation_state() == DictationState::Recording {
            return Err(ControllerError::Busy(
                "Stop recording before playing saved audio.".into(),
            ));
        }
        if self.meetings.engine.active_meeting_id().is_some() {
            return Err(ControllerError::Busy(
                "End the meeting before playing saved audio.".into(),
            ));
        }
        let resolved = self.resolve_audio_path(path);
        let st = self.audio_player.load_and_play(&resolved, start_ms)?;
        self.emit_audio_playback(&st);
        Ok(AudioPlaybackPlayResult {
            playing: st.playing,
            duration_ms: st.duration_ms,
            position_ms: st.position_ms,
            path: st
                .path
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| path.to_owned()),
        })
    }

    pub fn audio_playback_pause(&self) -> AudioPlaybackPauseResult {
        let st = self.audio_player.pause();
        self.emit_audio_playback(&st);
        AudioPlaybackPauseResult {
            playing: st.playing,
            position_ms: st.position_ms,
        }
    }

    pub fn audio_playback_seek(
        &self,
        position_ms: u64,
    ) -> ControllerResult<AudioPlaybackSeekResult> {
        let st = self.audio_player.seek(position_ms)?;
        self.emit_audio_playback(&st);
        Ok(AudioPlaybackSeekResult {
            position_ms: st.position_ms,
        })
    }

    pub fn audio_playback_stop(&self) -> AudioPlaybackStopResult {
        self.audio_player.stop();
        let st = self.audio_player.state();
        self.emit_audio_playback(&st);
        AudioPlaybackStopResult { stopped: true }
    }

    #[must_use]
    pub fn audio_playback_state(&self) -> AudioPlaybackState {
        let st = self.audio_player.state();
        AudioPlaybackState {
            playing: st.playing,
            path: st.path.map(|p| p.display().to_string()),
            position_ms: st.position_ms,
            duration_ms: st.duration_ms,
        }
    }
}
