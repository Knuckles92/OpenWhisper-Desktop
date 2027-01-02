//! Drawing on the screen during a walkthrough.
//!
//! The rules (which tool is up, when a mark leaves, when a screenshot is due) are
//! `ow_walkthrough::live::Board`. This wraps one board for a recording so the windows, the click
//! monitor and the screenshot worker can share it.
use ow_app::controller::{AppController, CaptureRegionInput, UiWalkthroughDetail};
use ow_core::{WalkthroughSettings, WalkthroughSnapMode as Mode, settings::SnapRedactStyle};
use ow_walkthrough::{
    live::{Action, Board, Display, Shot, View},
    snap::{Annotation, Point},
    snap_session::{Request, Source},
};
use rune::TextEdit;
use std::{
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// The id of a drawing session that belongs to no walkthrough.
pub const STANDALONE: &str = "standalone";

fn unpoisoned<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct LiveInk {
    pub id: String,
    pub auto: bool,
    board: Mutex<Board>,
    started: Instant,
    /// Held while a screenshot is taken, so finishing waits for it.
    gate: Mutex<()>,
    working: AtomicBool,
    controller: Weak<AppController>,
}

/// What happened to a screenshot that was due.
pub type Taken = Result<Option<UiWalkthroughDetail>, String>;

impl LiveInk {
    #[must_use]
    pub fn new(
        id: String,
        displays: Vec<Display>,
        auto: bool,
        prefs: WalkthroughSettings,
        controller: Weak<AppController>,
    ) -> Self {
        Self {
            id,
            auto,
            board: Mutex::new(Board::new(displays, auto, prefs)),
            started: Instant::now(),
            gate: Mutex::new(()),
            working: AtomicBool::new(false),
            controller,
        }
    }

    #[must_use]
    pub fn standalone(&self) -> bool {
        self.id == STANDALONE
    }

    #[must_use]
    pub fn now(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    pub fn board(&self) -> MutexGuard<'_, Board> {
        unpoisoned(&self.board)
    }

    #[must_use]
    pub fn view(&self, screen: Option<usize>) -> View {
        self.board().view(screen, self.now())
    }

    /// Time until the board has something to do on its own.
    #[must_use]
    pub fn wait(&self) -> Option<Duration> {
        let at = self.board().deadline()?;
        Some(Duration::from_millis(at.saturating_sub(self.now())))
    }

    /// Whether a worker should run [`Self::work`]. Says yes once until that worker is done.
    #[must_use]
    pub fn claim_work(&self) -> bool {
        self.wait().is_some_and(|left| left.is_zero()) && !self.working.swap(true, Ordering::AcqRel)
    }

    /// Clear expired marks, or take the screenshot that is due.
    pub fn work(&self) -> Option<Taken> {
        let _gate = unpoisoned(&self.gate);
        let taken = self.take_due();
        self.working.store(false, Ordering::Release);
        taken
    }

    fn take_due(&self) -> Option<Taken> {
        let now = self.now();
        let shot = self.board().due(now)?;
        let screen = shot.screen;
        let taken = self.capture(shot);
        let now = self.now();
        self.board().complete(screen, taken.is_ok(), now);
        Some(taken)
    }

    fn capture(&self, shot: Shot) -> Taken {
        let Some(ctrl) = self.controller.upgrade() else {
            // The demo has no desktop to photograph.
            return Ok(None);
        };
        if self.standalone() {
            return save_standalone(&ctrl, shot).map(|()| None);
        }
        ctrl.capture_drawing(&self.id, shot)
            .map(Some)
            .map_err(|e| e.to_string())
    }

    /// Take every screenshot that is still coming, before the recording ends.
    pub fn finish(&self) -> Vec<Taken> {
        let _gate = unpoisoned(&self.gate);
        let mut taken = Vec::new();
        loop {
            self.board().flush(self.now());
            let Some(shot) = self.take_due() else {
                return taken;
            };
            taken.push(shot);
        }
    }

    /// A click on the desktop below. Only Auto Mode turns it into a screenshot.
    pub fn click(&self, point: Point) -> bool {
        self.board().click(point, self.now())
    }

    #[must_use]
    pub fn auto_held(&self) -> bool {
        self.board().auto_held
    }

    pub fn set_auto_held(&self, held: bool) {
        self.board().set_auto_held(held);
    }

    pub fn repeat_area(&self) -> bool {
        let now = self.now();
        self.board().repeat_last_region(now)
    }

    #[must_use]
    pub fn has_repeatable_region(&self) -> bool {
        self.board().repeatable_region().is_some()
    }

    pub fn record_last_region(&self, screen: usize, rect: ow_walkthrough::snap::Rect) {
        self.board().record_last_region(screen, rect);
    }

    /// Answer a request for a screenshot. `None` leaves it to the frozen-screen picker.
    pub fn route(&self, req: &Request, pointer: Option<Point>) -> Option<Routed> {
        if req.walkthrough_id.as_deref() != Some(self.id.as_str()) {
            return None;
        }
        let now = self.now();
        let mut board = self.board();
        if self.auto {
            return (req.source == Source::Panel && !req.chosen).then_some(Routed::Draw);
        }
        if req.chosen && matches!(req.mode, Mode::Window | Mode::Region) {
            return None;
        }
        if board.busy {
            return Some(Routed::Taken { counting: None });
        }
        let delay = if req.source == Source::Tray {
            // Let the tray's menu close first.
            160
        } else if req.chosen && req.mode == Mode::Delayed {
            3000
        } else {
            0
        };
        let target = pointer
            .filter(|_| req.source == Source::Shortcut || !board.has_marks())
            .and_then(|p| board.pointed(p));
        let at = now + delay;
        board.manual(target, req.chosen && req.mode == Mode::Screen, at);
        Some(Routed::Taken {
            counting: (delay == 3000).then_some(at),
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Routed {
    /// Auto Mode's button puts the pen in hand.
    Draw,
    /// The screenshot is on its way, with its deadline when a countdown should show.
    Taken { counting: Option<u64> },
}

fn save_standalone(ctrl: &AppController, shot: Shot) -> Result<(), String> {
    let mut image = ctrl
        .capture_frame(Some(CaptureRegionInput {
            x: shot.bounds.x,
            y: shot.bounds.y,
            width: shot.bounds.width as u32,
            height: shot.bounds.height as u32,
        }))
        .map_err(|e| e.to_string())?;
    shot.paint(&mut image);
    let png = image.to_png_bytes().map_err(|e| e.to_string())?;
    let path = ow_walkthrough::storage::new_screenshot_path(
        &ctrl.save_folders().captures,
        chrono::Local::now(),
    )
    .map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    ow_walkthrough::storage::atomic_write_bytes(&path, &png).map_err(|e| e.to_string())?;
    ow_platform::clipboard::default_clipboard()
        .write_image_file(&path, &png)
        .map_err(|e| e.to_string())
}

/// A mark being dragged out.
pub struct InkDraft {
    pub screen: usize,
    pub mark: Annotation,
    pub pinned: bool,
}

/// A text label being typed where it will stay.
pub struct InkLabel {
    pub screen: usize,
    pub at: [f32; 2],
    pub pinned: bool,
    pub edit: TextEdit,
}

/// One drawing session as the windows show it.
pub struct InkSession {
    pub live: Arc<LiveInk>,
    pub draft: Option<InkDraft>,
    pub label: Option<InkLabel>,
    /// Corners of the capture region being dragged out.
    pub region_draft: Option<(usize, [f32; 4])>,
    /// The window under the pointer while picking one, in the display's pixels.
    pub hover: Option<(usize, ow_walkthrough::snap::Rect)>,
    pub delay_open: bool,
    /// The pointer left the open delay picker at this moment.
    pub delay_left: Option<Instant>,
    /// Whether the F8 and F9 shortcuts are this session's.
    pub shortcuts: [bool; 2],
    pub hidden: bool,
    pub counting_until: Option<u64>,
    /// When true in Manual Mode, pressing Snap on the bar runs a 3-second countdown.
    pub delayed_snap: bool,
}

impl InkSession {
    #[must_use]
    pub fn new(live: Arc<LiveInk>) -> Self {
        Self {
            live,
            draft: None,
            label: None,
            region_draft: None,
            hover: None,
            delay_open: false,
            delay_left: None,
            shortcuts: [false; 2],
            hidden: false,
            counting_until: None,
            delayed_snap: false,
        }
    }

    /// A session with no app behind it, for the demo, previews and tests.
    #[must_use]
    pub fn demo(id: &str, auto: bool, delay: u16) -> Self {
        let prefs = WalkthroughSettings {
            walkthrough_capture_delay: delay,
            snap_to_edges: true,
            ..WalkthroughSettings::default()
        };
        let display = Display {
            name: "Demo".into(),
            bounds: ow_walkthrough::snap::Rect::new(0, 0, 1440, 900),
            scale: 1.0,
            targets: vec![ow_walkthrough::snap::Rect::new(180, 120, 900, 600)],
        };
        Self::new(Arc::new(LiveInk::new(
            id.into(),
            vec![display],
            auto,
            prefs,
            Weak::new(),
        )))
    }

    /// Forget unfinished work: a half-drawn mark, a label, a picked window.
    pub fn drop_draft(&mut self) {
        self.draft = None;
        self.label = None;
        self.region_draft = None;
        self.hover = None;
    }

    #[must_use]
    pub fn armed(&self) -> bool {
        self.live.board().tool.is_some()
    }
}

/// Where the hidden-under-a-cover version of a display's pixels is kept.
#[must_use]
pub fn cover_key(screen: usize, style: SnapRedactStyle) -> String {
    format!("ink-cover-{screen}-{style:?}")
}

/// Run one board action from a window, for tests and handlers.
pub fn act(ink: &InkSession, screen: Option<usize>, action: Action) -> Result<(), &'static str> {
    let now = ink.live.now();
    ink.live.board().apply(screen, action, now)
}
