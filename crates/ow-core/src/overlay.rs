//! Lifetime of feedback that may outlast the dictation job which produced it.
//! See a07-28 through a07-38. Timers and first paints belong to one presentation.
mod feedback;
pub use feedback::{Feedback, FeedbackKind};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transition {
    Keep,
    Caption,
    Fade(Duration),
    Hide,
    Show {
        recording: bool,
        expires: Option<Duration>,
    },
}

#[derive(Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Listening,
    Working,
    Fading,
    Language,
    Moment,
}

#[derive(Default)]
pub struct OverlayLifetime {
    generation: u32,
    phase: Phase,
}

impl OverlayLifetime {
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// Returning to idle immediately after publishing a notice must not erase it.
    /// Explicitly switching off the overlay always wins.
    pub fn change(&mut self, state: &str, disabled: bool, text: &str) -> Transition {
        let hidden = matches!(state, "Hidden" | "Idle");
        if !disabled {
            match (&self.phase, state) {
                // A repeated idle event never restarts a running timer.
                (Phase::Fading | Phase::Moment | Phase::Language, _) if hidden => {
                    return Transition::Keep;
                }
                (Phase::Working, _) if hidden => {
                    self.phase = Phase::Fading;
                    self.generation = self.generation.wrapping_add(1);
                    return Transition::Fade(Duration::from_millis(250));
                }
                // The language chip already confirms a change during recording.
                (phase, "MomentLanguage") if !matches!(phase, Phase::Idle | Phase::Language) => {
                    return Transition::Keep;
                }
                (Phase::Listening | Phase::Working, "MomentEnabled" | "MomentDisabled")
                | (Phase::Listening, "MomentNotice") => return Transition::Caption,
                _ => {}
            }
        }
        self.generation = self.generation.wrapping_add(1);
        if disabled || hidden {
            self.phase = Phase::Idle;
            return Transition::Hide;
        }
        let ms = match state {
            "MomentCanceled" => Some(1200),
            "MomentCopied" | "MomentLanguage" | "MomentEnabled" | "MomentDisabled" => Some(1500),
            "MomentNotice" | "Error" => Some(2500 + 25 * text.chars().count() as u64),
            _ => None,
        };
        self.phase = match state {
            "Processing" | "CleaningUp" | "MomentLargeFileSplit" => Phase::Working,
            "MomentLanguage" => Phase::Language,
            _ if ms.is_some() => Phase::Moment,
            _ => Phase::Listening,
        };
        Transition::Show {
            recording: matches!(state, "Recording" | "Streaming" | "CommandMode"),
            expires: ms.map(Duration::from_millis),
        }
    }

    pub fn expire(&mut self, generation: u32) -> bool {
        if !matches!(self.phase, Phase::Moment | Phase::Language | Phase::Fading)
            || generation != self.generation
        {
            return false;
        }
        self.phase = Phase::Idle;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn returning_to_idle_keeps_a_moment_and_stale_timers_cannot_end_recordings() {
        let mut life = OverlayLifetime::default();
        for (state, duration) in [
            ("MomentCanceled", 1200),
            ("MomentCopied", 1500),
            ("MomentEnabled", 1500),
            ("MomentDisabled", 1500),
            ("MomentLanguage", 1500),
            ("MomentNotice", 2550),
            ("Error", 2550),
        ] {
            assert_eq!(
                life.change(state, false, "Hi"),
                Transition::Show {
                    recording: false,
                    expires: Some(Duration::from_millis(duration))
                }
            );
            let moment = life.generation();
            assert_eq!(life.change("Hidden", false, ""), Transition::Keep);
            assert_eq!(life.generation(), moment);
            assert_eq!(
                life.change("Recording", false, ""),
                Transition::Show {
                    recording: true,
                    expires: None
                }
            );
            assert!(!life.expire(moment));
            assert_eq!(life.change("Hidden", false, ""), Transition::Hide);
        }
    }

    #[test]
    fn finish_fades_without_delaying_or_hiding_a_new_recording() {
        for state in ["Processing", "CleaningUp"] {
            let mut life = OverlayLifetime::default();
            life.change(state, false, "");
            assert_eq!(
                life.change("Hidden", false, ""),
                Transition::Fade(Duration::from_millis(250))
            );
            let fade = life.generation();
            assert_eq!(life.change("Idle", false, ""), Transition::Keep);
            assert_eq!(life.generation(), fade);
            life.change("Recording", false, "");
            assert!(!life.expire(fade));
            life.change(state, false, "");
            assert_eq!(life.change("Hidden", true, ""), Transition::Hide);
            life.change(state, false, "");
            life.change("Hidden", false, "");
            assert!(life.expire(life.generation()));
            assert_eq!(life.change("Hidden", false, ""), Transition::Hide);
        }
    }

    #[test]
    fn shortcut_feedback_does_not_interrupt_the_active_job() {
        let mut life = OverlayLifetime::default();
        for state in ["Recording", "CommandMode", "Processing", "CleaningUp"] {
            life.change(state, false, "");
            let active = life.generation();
            assert_eq!(life.change("MomentLanguage", false, ""), Transition::Keep);
            assert_eq!(
                life.change("MomentDisabled", false, "Disabled"),
                Transition::Caption
            );
            assert_eq!(
                life.change("MomentEnabled", false, "Enabled"),
                Transition::Caption
            );
            assert_eq!(life.generation(), active);
        }
        life.change("Hidden", false, "");
        let fade = life.generation();
        life.change("MomentNotice", false, "Done");
        assert!(!life.expire(fade));
        assert!(life.expire(life.generation()));
    }

    #[test]
    fn repeat_notices_restart_and_user_hidden_overrides_every_state() {
        let mut life = OverlayLifetime::default();
        life.change("MomentCopied", false, "");
        let old = life.generation();
        life.change("MomentCopied", false, "");
        assert!(!life.expire(old));
        assert!(life.expire(life.generation()));
        assert!(!life.expire(life.generation()));
        life.change("MomentCanceled", false, "");
        assert_eq!(life.change("Hidden", true, ""), Transition::Hide);
        assert_eq!(life.change("Recording", true, ""), Transition::Hide);
    }
}
