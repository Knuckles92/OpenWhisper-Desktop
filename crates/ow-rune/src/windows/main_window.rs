//! Moves the main window out of the way while a walkthrough records.
//!
//! The Walkthrough switch "Minimize to tray" hides the window when a recording starts and
//! brings it back when the recording stops, as the Python app does. A window that was already
//! away, or that the user reopened meanwhile, is left alone.

use crate::state::AppState;

/// The walkthrough whose start put the main window away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Away {
    id: String,
    /// Hiding is a request, so the window stays visible for a moment afterwards.
    left_screen: bool,
}

impl Away {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            left_screen: false,
        }
    }

    /// Note whether the window is on screen. False once the user has reopened it.
    fn still_away(&mut self, on_screen: bool) -> bool {
        if on_screen && self.left_screen {
            return false;
        }
        self.left_screen |= !on_screen;
        true
    }
}

fn on_screen(s: &AppState) -> bool {
    s.main_handle
        .as_ref()
        .is_some_and(|window| window.is_visible() && window.is_minimized() != Some(true))
}

/// Put the window away for walkthrough `id`, if it is on screen.
pub fn put_away(s: &mut AppState, id: &str) {
    if !on_screen(s) {
        return;
    }
    let Some(window) = s.main_handle.clone() else {
        return;
    };
    s.menu = None;
    if s.tray_available {
        window.hide();
    } else {
        window.minimize();
    }
    s.away_for_walkthrough = Some(Away::new(id));
}

/// Walkthrough `id` stopped recording, so bring back the window it put away.
pub fn walkthrough_stopped(s: &mut AppState, id: &str) {
    if s.away_for_walkthrough
        .as_ref()
        .is_some_and(|away| away.id == id)
    {
        bring_back(s);
    }
}

/// Follow a window the user reopened, and cover recordings that end without a stop event.
pub fn sync(s: &mut AppState) {
    let on_screen = on_screen(s);
    let Some(away) = &mut s.away_for_walkthrough else {
        return;
    };
    if !away.still_away(on_screen) {
        s.away_for_walkthrough = None;
    } else if !s.walkthrough_recording {
        bring_back(s);
    }
}

fn bring_back(s: &mut AppState) {
    s.away_for_walkthrough = None;
    let Some(window) = &s.main_handle else {
        return;
    };
    if s.tray_available {
        // Leaves the keyboard with the app a finished walkthrough is pasted into.
        window.show();
    } else {
        window.open();
    }
}

#[cfg(test)]
mod tests {
    use super::{Away, sync, walkthrough_stopped};
    use crate::state::AppState;

    #[test]
    fn a_window_the_user_reopens_is_theirs_again() {
        let mut away = Away::new("a");
        assert!(away.still_away(true), "the hide has not been applied yet");
        assert!(away.still_away(false));
        assert!(away.still_away(false));
        assert!(!away.still_away(true));
    }

    #[test]
    fn only_the_end_of_its_own_recording_brings_the_window_back() {
        let mut s = AppState::new_with_backend(None, true);
        s.walkthrough_recording = true;
        s.away_for_walkthrough = Some(Away::new("a"));
        walkthrough_stopped(&mut s, "b");
        sync(&mut s);
        assert!(s.away_for_walkthrough.is_some());
        walkthrough_stopped(&mut s, "a");
        assert!(s.away_for_walkthrough.is_none());

        // A discarded recording ends without a stop event.
        s.away_for_walkthrough = Some(Away::new("c"));
        s.walkthrough_recording = false;
        sync(&mut s);
        assert!(s.away_for_walkthrough.is_none());
    }
}
