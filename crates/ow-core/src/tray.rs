//! What the primary tray command will do, derived from the capture owner.
use crate::{DictationState, MeetingState};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Activity {
    #[default]
    Idle,
    Recording,
    Processing,
    Walkthrough,
    Starting,
    Meeting,
    Paused,
    Ending,
    Finalizing,
}

impl Activity {
    pub fn current(
        meeting: MeetingState,
        walkthrough: bool,
        dictation: DictationState,
        finalizing: bool,
    ) -> Self {
        match meeting {
            MeetingState::Starting => Self::Starting,
            MeetingState::Ending => Self::Ending,
            MeetingState::Active => Self::Meeting,
            MeetingState::Paused => Self::Paused,
            _ if walkthrough => Self::Walkthrough,
            _ if dictation == DictationState::Recording => Self::Recording,
            _ if dictation != DictationState::Idle => Self::Processing,
            MeetingState::Finalizing => Self::Finalizing,
            _ if finalizing => Self::Finalizing,
            _ => Self::Idle,
        }
    }

    pub fn primary_label(self) -> &'static str {
        match self {
            Self::Idle | Self::Finalizing => "Start Recording",
            Self::Recording => "Stop Recording",
            Self::Processing => "Processing Dictation…",
            Self::Walkthrough => "Finish Walkthrough",
            Self::Starting => "Starting meeting…",
            Self::Meeting => "Pause Meeting",
            Self::Paused => "Resume Meeting",
            Self::Ending => "Ending meeting…",
        }
    }

    pub fn primary_enabled(self) -> bool {
        !matches!(self, Self::Starting | Self::Ending | Self::Processing)
    }

    pub fn can_start_walkthrough(self) -> bool {
        matches!(self, Self::Idle | Self::Finalizing)
    }

    pub fn meeting_enabled(self) -> bool {
        matches!(self, Self::Idle | Self::Meeting | Self::Paused)
    }

    pub fn tooltip(self, version: Option<&str>) -> String {
        let status = match self {
            Self::Idle => "",
            Self::Recording => "Recording",
            Self::Processing => "Processing dictation",
            Self::Walkthrough => "Walkthrough",
            Self::Starting => "Starting",
            Self::Meeting => "In meeting",
            Self::Paused => "Paused",
            Self::Ending => "Ending",
            Self::Finalizing => "Finalizing",
        };
        let mut tip = String::from("RustyWhisper");
        if !status.is_empty() {
            tip.push_str(" · ");
            tip.push_str(status);
        }
        if let Some(version) = version {
            tip.push_str(&format!(" · Update {version} available"));
        }
        tip
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walkthrough_owns_the_primary_command_even_while_recording() {
        for (walkthrough, expected) in [(true, "Finish Walkthrough"), (false, "Stop Recording")] {
            let state = Activity::current(
                MeetingState::Idle,
                walkthrough,
                DictationState::Recording,
                false,
            );
            assert_eq!(state.primary_label(), expected);
            assert!(state.primary_enabled());
            assert!(!state.meeting_enabled());
            assert!(!state.can_start_walkthrough());
        }
    }

    #[test]
    fn updates_preserve_pause_and_transition_controls() {
        for (phase, primary, enabled) in [
            (MeetingState::Starting, "Starting meeting…", false),
            (MeetingState::Active, "Pause Meeting", true),
            (MeetingState::Paused, "Resume Meeting", true),
            (MeetingState::Ending, "Ending meeting…", false),
        ] {
            let state = Activity::current(phase, false, DictationState::Idle, false);
            assert_eq!(state.primary_label(), primary);
            assert_eq!(state.primary_enabled(), enabled);
            assert_eq!(state.meeting_enabled(), enabled);
            assert!(!state.can_start_walkthrough());
        }
        assert_eq!(
            Activity::Paused.tooltip(Some("2.9.26")),
            "RustyWhisper · Paused · Update 2.9.26 available"
        );
        assert_eq!(Activity::Idle.tooltip(None), "RustyWhisper");
    }

    #[test]
    fn release_capture_before_finalization_finishes() {
        let state = Activity::current(MeetingState::Ended, false, DictationState::Idle, true);
        assert!(state.primary_enabled());
        assert!(!state.meeting_enabled());
        assert_eq!(state.primary_label(), "Start Recording");
        assert_eq!(
            Activity::current(
                MeetingState::Finalizing,
                false,
                DictationState::Recording,
                true
            ),
            Activity::Recording
        );
        assert!(!Activity::Processing.primary_enabled());
        assert!(Activity::Idle.meeting_enabled());
    }
}
