//! A manual Snap is shared by the recording panel, tray and keyboard.
use crate::snap::{MIN_WINDOW_TARGET, Point, Rect, WindowInfo};
use ow_core::WalkthroughSnapMode as Mode;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Shortcut,
    Panel,
    Tray,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub walkthrough_id: Option<String>,
    pub source: Source,
    pub mode: Mode,
    pub chosen: bool,
}

impl Request {
    #[must_use]
    pub fn new(
        walkthrough_id: Option<String>,
        source: Source,
        saved: Mode,
        choice: Option<Mode>,
    ) -> Self {
        let mode = if walkthrough_id.is_none() {
            Mode::Region
        } else {
            choice.unwrap_or(saved)
        };
        Self {
            walkthrough_id,
            mode,
            source,
            chosen: choice.is_some(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Start {
    Capture { token: u64, seconds: u8 },
    Keep,
    Busy,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Counting,
    Grabbing,
    Selecting,
    Saving,
}

/// A timer may outlive its recording. Its token cannot act on the next one.
#[derive(Default, Debug)]
pub struct Sequence {
    token: u64,
    phase: Phase,
    id: Option<String>,
    finish: bool,
}

impl Sequence {
    pub fn start(&mut self, req: &Request) -> Start {
        let accelerate = match self.phase {
            Phase::Selecting => return Start::Keep,
            Phase::Grabbing | Phase::Saving => return Start::Busy,
            Phase::Counting => !req.chosen && self.id == req.walkthrough_id,
            Phase::Idle => false,
        };
        self.token = self.token.wrapping_add(1);
        self.id.clone_from(&req.walkthrough_id);
        self.finish = false;
        let seconds = if req.mode == Mode::Delayed && !accelerate {
            3
        } else {
            0
        };
        self.phase = if seconds > 0 {
            Phase::Counting
        } else {
            Phase::Grabbing
        };
        Start::Capture {
            token: self.token,
            seconds,
        }
    }

    #[must_use]
    pub fn current(&self, token: u64) -> bool {
        self.token == token && self.phase != Phase::Idle
    }

    #[must_use]
    pub fn for_guide(&self, id: &str) -> bool {
        self.id.as_deref() == Some(id) && self.phase != Phase::Idle
    }

    pub fn grab(&mut self, token: u64) -> bool {
        if self.token != token || !matches!(self.phase, Phase::Counting | Phase::Grabbing) {
            return false;
        }
        self.phase = Phase::Grabbing;
        true
    }

    pub fn select(&mut self, token: u64) -> bool {
        if self.token != token || self.phase != Phase::Grabbing {
            return false;
        }
        self.phase = Phase::Selecting;
        true
    }

    pub fn save(&mut self, token: u64) -> bool {
        if self.token != token || self.phase != Phase::Selecting {
            return false;
        }
        self.phase = Phase::Saving;
        true
    }

    pub fn retry(&mut self, token: u64) {
        if self.token == token && self.phase == Phase::Saving {
            self.phase = Phase::Selecting;
        }
    }

    pub fn finish_after_selection(&mut self, id: &str) -> bool {
        if !self.for_guide(id) || !matches!(self.phase, Phase::Selecting | Phase::Saving) {
            return false;
        }
        self.finish = true;
        true
    }

    /// Return the walkthrough to finish when the user asked to stop while drawing.
    pub fn close(&mut self, token: u64) -> Option<String> {
        if !self.current(token) {
            return None;
        }
        self.phase = Phase::Idle;
        let id = self.id.take();
        if self.finish { id } else { None }
    }

    #[must_use]
    pub fn token(&self) -> u64 {
        self.token
    }
}

/// Physical coordinates throughout, including negative monitor origins.
/// Requests from our controls use the front window on that display.
#[must_use]
pub fn window_crop(
    bounds: Rect,
    pointer: Point,
    source: Source,
    windows: &[WindowInfo],
) -> Option<Rect> {
    let front = source != Source::Shortcut
        || windows.iter().any(|w| {
            w.is_own_window && w.visible && !w.cloaked && !w.minimized && w.frame.contains(pointer)
        });
    windows
        .iter()
        .filter(|w| {
            w.visible
                && !w.minimized
                && !w.cloaked
                && !w.is_own_window
                && w.frame.width >= MIN_WINDOW_TARGET
                && w.frame.height >= MIN_WINDOW_TARGET
        })
        .find_map(|w| {
            let rect = w.frame.intersect(bounds);
            (!rect.is_empty() && (front || rect.contains(pointer))).then_some(rect)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_and_repeated_delayed_requests() {
        let mut s = Sequence::default();
        let standalone = Request::new(None, Source::Shortcut, Mode::Window, None);
        assert_eq!(standalone.mode, Mode::Region);
        let queued = Request::new(Some("a".into()), Source::Shortcut, Mode::Delayed, None);
        let Start::Capture { token, seconds: 3 } = s.start(&queued) else {
            panic!()
        };
        let Start::Capture {
            token: now,
            seconds: 0,
        } = s.start(&queued)
        else {
            panic!()
        };
        assert!(!s.grab(token));
        assert!(s.grab(now));
        assert_eq!(s.start(&queued), Start::Busy);
        assert!(s.select(now));
        assert_eq!(s.start(&queued), Start::Keep);
        assert!(!s.finish_after_selection("unrelated"));
        assert!(s.finish_after_selection("a"));
        assert!(s.save(now));
        assert!(!s.save(now));
        assert_eq!(s.close(now).as_deref(), Some("a"));
        assert!(!s.current(now));
        assert_eq!(s.close(now), None);
    }

    #[test]
    fn choosing_delay_again_restarts_it_and_cancel_invalidates_the_timer() {
        let req = Request::new(
            Some("a".into()),
            Source::Panel,
            Mode::Screen,
            Some(Mode::Delayed),
        );
        let mut s = Sequence::default();
        let Start::Capture { token: first, .. } = s.start(&req) else {
            panic!()
        };
        let Start::Capture { token, seconds: 3 } = s.start(&req) else {
            panic!()
        };
        assert!(!s.grab(first));
        assert!(s.for_guide("a"));
        s.close(token);
        assert!(!s.grab(token));
    }

    #[test]
    fn window_mode_uses_z_order_under_the_pointer_or_in_front_of_the_panel() {
        let bounds = Rect::new(-1920, 0, 1920, 1080);
        let frame = |x, y, w, h| WindowInfo {
            id: 0,
            title: String::new(),
            frame: Rect::new(x, y, w, h),
            visible: true,
            minimized: false,
            cloaked: false,
            is_own_window: false,
        };
        let mut windows = vec![
            frame(-1910, 0, 1920, 1080),
            frame(-300, 100, 600, 600),
            frame(-2000, 0, 1600, 2000),
        ];
        windows[0].cloaked = true;
        let p = Point::new(-900, 300);
        assert_eq!(
            window_crop(bounds, p, Source::Shortcut, &windows),
            Some(Rect::new(-1920, 0, 1520, 1080))
        );
        let front = Some(Rect::new(-300, 100, 300, 600));
        assert_eq!(window_crop(bounds, p, Source::Panel, &windows), front);
        windows[0].cloaked = false;
        windows[0].is_own_window = true;
        assert_eq!(window_crop(bounds, p, Source::Shortcut, &windows), front);
    }
}
