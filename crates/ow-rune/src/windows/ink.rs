//! The windows for drawing on the screen during a walkthrough.
//!
//! A bar at the top of the screen, one see-through canvas for each display, and a small × at the
//! corner of a picked capture region. The rules live in [`crate::live_ink`]. This file shows them
//! and turns the pointer and keys into actions.
use super::ink_bar;
use crate::bridge_walkthrough::pointer;
use crate::live_ink::{InkDraft, InkLabel, InkSession, LiveInk, Routed, cover_key};
use crate::state::{AppState, ToastTone};
use crate::theme::{Theme, font};
use ow_core::settings::SnapRedactStyle;
use ow_walkthrough::live::{Action, Canvas, Tool, View};
use ow_walkthrough::snap::{
    self, Annotation, BOX_FILL_ALPHA, BOX_RADIUS, HIGHLIGHTER_ALPHA, Point, PointF, Rect, RectF,
    STEP_RADIUS, STEP_RING,
};
use ow_walkthrough::snap_session::Request;
use rune::{
    Color, Cursor, Cx, Drag, El, Key, KeyEvent, Phase, Shape, SharedWindowSpec, SurfaceFit,
    TextEdit, Tx, WindowHandle, WindowOptions, canvas_with, el, icon, row, text, text_input,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

const EDGE: f32 = 8.0;
const CLOSE: f32 = 24.0;
const LABEL_H: f32 = 28.0;
/// How long after a canvas appears the controls are kept above it.
const RAISE_FOR: Duration = Duration::from_millis(700);
/// A click on another display moves focus between canvases. Wait that long before deciding that
/// the person went to another app.
const BLUR_GRACE: Duration = Duration::from_millis(200);
const PICKER_AWAY: Duration = Duration::from_millis(600);

struct CanvasWindow {
    handle: WindowHandle,
    shown: bool,
    input: bool,
}

/// The windows of one drawing session.
#[derive(Default)]
pub struct InkWindows {
    bar: Option<(WindowHandle, [f32; 2])>,
    close: Option<(WindowHandle, (i32, i32))>,
    canvases: Vec<Option<CanvasWindow>>,
    armed: bool,
    raise_until: Option<Instant>,
    focused: Option<usize>,
    /// The bar or the region's × has the keyboard, right after a click on it.
    controls_focused: bool,
    blurred_at: Option<Instant>,
    checked_displays: Option<Instant>,
    last_excluded_from_capture: Option<bool>,
    #[cfg(windows)]
    previous: Option<isize>,
}

impl InkWindows {
    fn close_all(&mut self) {
        if let Some((w, _)) = self.bar.take() {
            w.close();
        }
        if let Some((w, _)) = self.close.take() {
            w.close();
        }
        for canvas in self.canvases.drain(..).flatten() {
            canvas.handle.close();
        }
        self.last_excluded_from_capture = None;
    }

    fn is_open(&self) -> bool {
        self.bar.is_some() || self.close.is_some() || !self.canvases.is_empty()
    }
}

pub fn color(c: snap::Color) -> Color {
    Color::srgb_u8(c.r, c.g, c.b)
}

// ---- the session ----

/// Show the drawing bar for `live`.
pub fn begin(s: &mut AppState, live: Arc<LiveInk>, tx: &mut Tx) {
    end(s);
    if let Some(b) = &s.backend {
        b.set_live_ink(Some(Arc::clone(&live)));
    }
    s.ink_session = Some(InkSession::new(live));
    s.wt_deep.ink_error = None;
    tx.wake_after(Duration::ZERO);
}

/// Put the bar, the canvases and every mark away.
pub fn end(s: &mut AppState) {
    if let Some(ink) = s.ink_session.take() {
        for screen in 0..ink.live.board().displays.len() {
            for style in [SnapRedactStyle::Blur, SnapRedactStyle::Pixelate] {
                s.media.remove(&cover_key(screen, style));
            }
        }
    }
    if let Some(b) = &s.backend {
        b.set_live_ink(None);
    }
    s.wt_deep.snap_countdown_secs = 0;
    s.wt_deep.snap_countdown_id = None;
    give_focus_back(s);
    s.ink_windows.close_all();
    s.ink_windows = InkWindows::default();
}

/// Do what a control, a key or a finished mark asked for.
pub fn perform(s: &mut AppState, screen: Option<usize>, action: Action, tx: &mut Tx) {
    if matches!(action, Action::Capture) {
        // A label that is still being typed belongs in the screenshot.
        commit_label(s, tx);
    }
    let Some(ink) = &mut s.ink_session else {
        return;
    };
    if matches!(action, Action::Undo) && ink.label.take().is_some() {
        apply(s, screen, Action::Abort, tx);
        return;
    }
    if matches!(action, Action::Tool { .. } | Action::Drop | Action::Clear) {
        ink.drop_draft();
        ink.delay_open = false;
    }
    apply(s, screen, action, tx);
}

fn apply(s: &mut AppState, screen: Option<usize>, action: Action, tx: &mut Tx) {
    let Some(ink) = &s.ink_session else {
        return;
    };
    let saved = matches!(
        action,
        Action::Keep { .. }
            | Action::Infill { .. }
            | Action::RedactStyle { .. }
            | Action::SnapEdges { .. }
            | Action::Delay { .. }
    );
    let now = ink.live.now();
    let result = {
        let mut board = ink.live.board();
        if board.busy {
            // A screenshot takes a moment. What is pressed meanwhile does nothing.
            return;
        }
        board.apply(screen, action.clone(), now)
    };
    s.wt_deep.ink_error = result.err().map(str::to_owned);
    if s.ink_windows.controls_focused && ink.armed() {
        focus_canvas(s, &ink.live);
    }
    if let Action::Delay { seconds } = action {
        s.walkthrough_ui.capture_delay_secs = seconds.min(255) as u8;
    }
    if saved && let Some(b) = s.backend.clone() {
        b.live_drawing_action(action.clone());
    }
    if matches!(action, Action::Tool { .. } | Action::RedactStyle { .. }) {
        refresh_covers(s, None);
    }
    tx.wake_after(Duration::ZERO);
}

/// The delay chip's ×: only the screenshot is dropped, the tool stays in hand.
pub fn cancel_shot(s: &mut AppState, tx: &mut Tx) {
    if let Some(ink) = &s.ink_session {
        let now = ink.live.now();
        ink.live.board().cancel_pending(now);
        tx.wake_after(Duration::ZERO);
    }
}

/// Manual Mode 3-second delayed capture from the top bar's Snap button.
pub fn snap_delayed(s: &mut AppState, tx: &mut Tx) {
    commit_label(s, tx);
    let Some(ink) = &mut s.ink_session else {
        return;
    };
    let now = ink.live.now();
    let at = now + 3000;
    let target = pointer().and_then(|p| ink.live.board().pointed(p));
    ink.live.board().manual(target, false, at);
    ink.counting_until = Some(at);
    tx.wake_after(Duration::ZERO);
}

/// Re-capture the active or most recently used region in one click (with display validation).
pub fn repeat_area(s: &mut AppState, tx: &mut Tx) -> bool {
    commit_label(s, tx);
    let Some(ink) = &s.ink_session else {
        return false;
    };
    if ink.live.repeat_area() {
        tx.wake_after(Duration::ZERO);
        true
    } else {
        false
    }
}

/// Esc in the app's own window: put the tool down. Returns whether there was one.
pub fn escape(s: &mut AppState, tx: &mut Tx) -> bool {
    if !s.ink_session.as_ref().is_some_and(InkSession::armed) {
        return false;
    }
    perform(s, None, Action::Drop, tx);
    true
}

/// Answer a screenshot request with the live drawing, unless it needs the frozen-screen picker.
pub fn route(s: &mut AppState, req: &Request, tx: &mut Tx) -> bool {
    let Some(ink) = &s.ink_session else {
        return false;
    };
    match ink.live.route(req, pointer()) {
        None => false,
        Some(Routed::Draw) => {
            if ink.live.board().tool != Some(Tool::Pen) {
                perform(s, None, Action::Tool { tool: Tool::Pen }, tx);
            }
            true
        }
        Some(Routed::Taken { counting }) => {
            commit_label(s, tx);
            if let Some(ink) = &mut s.ink_session {
                ink.counting_until = counting;
            }
            tx.wake_after(Duration::ZERO);
            true
        }
    }
}

/// The panel's countdown × while the board is counting.
pub fn cancel_countdown(s: &mut AppState) {
    if let Some(ink) = &mut s.ink_session
        && ink.counting_until.take().is_some()
    {
        let now = ink.live.now();
        ink.live.board().cancel(now);
    }
}

/// F8 and F9 while the bar is up.
pub fn shortcut(s: &mut AppState, owner: &str, action: &str, tx: &mut Tx) {
    let Some(ink) = s.ink_session.as_ref().filter(|i| i.live.id == owner) else {
        return;
    };
    let action = match action {
        "keep_marks" => Action::Keep {
            enabled: !ink.live.board().keep_marks(),
        },
        "clear" => Action::Clear,
        _ => return,
    };
    perform(s, None, action, tx);
}

/// Ask for a picture of what Blur or Pixelate will hide, for the canvases that show one.
fn refresh_covers(s: &AppState, only: Option<usize>) {
    let (Some(ink), Some(b)) = (&s.ink_session, &s.backend) else {
        return;
    };
    let v = ink.live.view(None);
    if v.tool != Some(Tool::Redact) || v.redact_style == SnapRedactStyle::Blackout {
        return;
    }
    for (screen, display) in ink.live.board().displays.iter().enumerate() {
        if only.is_none_or(|i| i == screen) {
            b.load_ink_cover(screen, display.bounds, display.scale, v.redact_style);
        }
    }
}

/// Everything about the session that moves on its own. Returns whether something on screen changed.
pub fn step(s: &mut AppState, tx: &mut Tx) -> bool {
    let hidden = s.snap_session.is_some();
    let paused = s.walkthrough_paused;
    let Some(ink) = &mut s.ink_session else {
        return false;
    };
    let hidden = hidden || paused && !ink.live.standalone();
    let mut changed = false;
    if hidden != ink.hidden {
        ink.hidden = hidden;
        changed = true;
        if hidden {
            ink.drop_draft();
            ink.delay_open = false;
            let now = ink.live.now();
            ink.live.board().cancel(now);
        }
    }
    if ink.delay_left.is_some_and(|at| at.elapsed() > PICKER_AWAY) {
        ink.delay_open = false;
        ink.delay_left = None;
        changed = true;
    }
    if let Some(at) = s.ink_windows.blurred_at
        && at.elapsed() > BLUR_GRACE
    {
        s.ink_windows.blurred_at = None;
        let ours = s.ink_windows.focused.is_some() || s.ink_windows.controls_focused;
        if !ours && !ink.live.board().busy && ink.armed() {
            // The person went to another app.
            ink.drop_draft();
            let now = ink.live.now();
            ink.live.board().cancel(now);
            changed = true;
        }
    }
    let now = ink.live.now();
    if let Some(at) = ink.counting_until {
        let on = ink.live.board().manual_deadline() == Some(at);
        let left = if on { at.saturating_sub(now) } else { 0 };
        s.wt_deep.snap_countdown_secs = left.div_ceil(1000) as u8;
        s.wt_deep.snap_countdown_id = (left > 0).then(|| ink.live.id.clone());
        if left == 0 {
            ink.counting_until = None;
        }
        changed = true;
    }
    changed |= ink.live.view(None).countdown_ms > 0;
    if ink.live.claim_work() {
        changed = true;
        if let Some(b) = s.backend.clone() {
            b.run_live_ink(Arc::clone(&ink.live));
        } else if ink.live.work().is_some() {
            s.toast("Took a screenshot", ToastTone::Success, tx);
        }
    }
    changed
}

/// How soon the session needs another look.
#[must_use]
pub fn next_wake(s: &AppState) -> Option<Duration> {
    let ink = s.ink_session.as_ref()?;
    let moving = ink.counting_until.is_some()
        || ink.delay_left.is_some()
        || s.ink_windows.blurred_at.is_some()
        || s.ink_windows.raise_until.is_some();
    let tick = Duration::from_millis(100);
    let wait = ink
        .live
        .wait()
        .map(|left| left.clamp(Duration::from_millis(8), tick));
    wait.or(moving.then_some(tick))
}

// ---- windows ----

/// Give the keyboard back to the app that had it, unless the person already moved on.
fn give_focus_back(s: &mut AppState) {
    #[cfg(windows)]
    if let Some(previous) = s.ink_windows.previous
        && (s.ink_windows.focused.is_some() || s.ink_windows.controls_focused)
        && let Some(canvas) = ow_platform::windows_ext::foreground_handle()
    {
        ow_platform::windows_ext::restore_drawing_focus(canvas, previous);
    }
    s.ink_windows.blurred_at = None;
}

fn options(position: (i32, i32)) -> WindowOptions {
    WindowOptions::default()
        .transparent(true)
        .borderless(true)
        .always_on_top(true)
        .resizable(false)
        // Windows would otherwise make a short window hundreds of points tall.
        .min_size((0.0, 0.0))
        .position(position)
        .linux(|l| l.skip_taskbar(true))
        .windows(|w| {
            w.tool_window(true)
                .skip_taskbar(true)
                .no_activate(true)
                .undecorated_shadow(false)
        })
}

fn keep_out_of_screenshots(handle: &WindowHandle, exclude: bool) {
    handle.set_exclude_from_capture(exclude);
}

fn zoom(s: &AppState) -> f32 {
    f32::from(s.settings.font_scale.clamp(90, 130)) / 100.0
}

/// Make the real windows match the session. Runs after every change and tick.
pub fn sync(s: &mut AppState, tx: &mut Tx) {
    if rune::is_headless() {
        return;
    }
    let Some(ink) = &s.ink_session else {
        if s.ink_windows.is_open() {
            s.ink_windows.close_all();
        }
        return;
    };
    let live = Arc::clone(&ink.live);
    let hidden = ink.hidden;
    let picker = ink.delay_open;
    if hidden {
        if s.ink_windows.is_open() {
            give_focus_back(s);
            s.ink_windows.close_all();
            s.ink_windows.armed = false;
        }
        return;
    }
    watch_displays(s, &live);
    let (displays, armed, active_tool, region, inked) = {
        let board = live.board();
        let inked: Vec<bool> = (0..board.displays.len())
            .map(|i| board.has_ink(i))
            .collect();
        (
            board.displays.clone(),
            board.tool.is_some(),
            board.tool,
            board.region,
            inked,
        )
    };
    let Some(home) = displays.first() else {
        return;
    };
    let zoom = zoom(s);
    let auto = live.auto;
    let exclude = crate::windows::exclude_capture_tools(s);

    if armed && !s.ink_windows.armed {
        #[cfg(windows)]
        if s.ink_windows.focused.is_none() && !s.ink_windows.controls_focused {
            s.ink_windows.previous = ow_platform::windows_ext::foreground_handle();
        }
        if let Some(b) = s.backend.clone() {
            b.refresh_ink_targets(Arc::clone(&live));
        }
    }

    s.ink_windows.canvases.resize_with(displays.len(), || None);
    for (i, d) in displays.iter().enumerate() {
        let show = armed || inked[i] || region.is_some_and(|(screen, _)| screen == i);
        let slot = &mut s.ink_windows.canvases[i];
        if slot.as_ref().is_some_and(|c| c.handle.is_closed()) {
            *slot = None;
        }
        match slot {
            None if show => {
                let size = (
                    (f64::from(d.bounds.width) / d.scale) as f32,
                    (f64::from(d.bounds.height) / d.scale) as f32,
                );
                let handle = tx.open_shared_window(
                    SharedWindowSpec::new(
                        format!("ink-{i}"),
                        "RustyWhisper Live Ink",
                        size,
                        canvas_window,
                    )
                    .options(options((d.bounds.x, d.bounds.y)).click_through(!armed))
                    .poll(crate::poll)
                    .on_key_capture(on_ink_key)
                    .on_focus(canvas_focus)
                    .open_inactive(),
                );
                let _ = handle.set_click_through(!armed);
                keep_out_of_screenshots(&handle, exclude);
                *slot = Some(CanvasWindow {
                    handle,
                    shown: true,
                    input: armed,
                });
                s.ink_windows.raise_until = Some(Instant::now() + RAISE_FOR);
            }
            None => {}
            Some(canvas) => {
                if canvas.input != armed {
                    let _ = canvas.handle.set_click_through(!armed);
                    canvas.input = armed;
                }
                if canvas.shown != show {
                    canvas.handle.set_visible(show);
                    canvas.shown = show;
                    if show {
                        s.ink_windows.raise_until = Some(Instant::now() + RAISE_FOR);
                    }
                }
            }
        }
    }

    if armed && !s.ink_windows.armed {
        focus_canvas(s, &live);
        s.ink_windows.raise_until = Some(Instant::now() + RAISE_FOR);
    } else if !armed && s.ink_windows.armed {
        give_focus_back(s);
    }
    s.ink_windows.armed = armed;

    let standalone = live.standalone();
    let avail = room(home.bounds, home.scale, zoom);
    let size = ink_bar::window_size(auto, avail, active_tool, standalone, picker).map(|n| n * zoom);
    let left = (f64::from(home.bounds.width) - f64::from(size[0]) * home.scale) / 2.0;
    let place = (
        home.bounds.x + left.round().max(0.0) as i32,
        home.bounds.y + (f64::from(EDGE) * home.scale).round() as i32,
    );
    if s.ink_windows.bar.as_ref().is_some_and(|b| b.0.is_closed()) {
        s.ink_windows.bar = None;
    }
    match &mut s.ink_windows.bar {
        None => {
            let handle = tx.open_shared_window(
                SharedWindowSpec::new(
                    "ink-bar",
                    "RustyWhisper Live Ink Controls",
                    (size[0], size[1]),
                    bar_window,
                )
                .options(options(place))
                .poll(crate::poll)
                .on_key_capture(on_ink_key)
                .on_focus(control_focus)
                .open_inactive(),
            );
            keep_out_of_screenshots(&handle, exclude);
            s.ink_windows.bar = Some((handle, size));
        }
        Some((handle, current)) if *current != size => {
            handle.resize_instant((size[0], size[1]));
            handle.set_position(place);
            *current = size;
        }
        Some(_) => {}
    }
    sync_region_close(s, &displays, region, exclude, tx);

    if s.ink_windows.last_excluded_from_capture != Some(exclude) {
        if let Some((handle, _)) = &s.ink_windows.bar {
            keep_out_of_screenshots(handle, exclude);
        }
        if let Some((handle, _)) = &s.ink_windows.close {
            keep_out_of_screenshots(handle, exclude);
        }
        for canvas in s.ink_windows.canvases.iter().flatten() {
            keep_out_of_screenshots(&canvas.handle, exclude);
        }
        s.ink_windows.last_excluded_from_capture = Some(exclude);
    }

    if let Some(until) = s.ink_windows.raise_until {
        let bar = s.ink_windows.bar.as_ref().map(|b| &b.0);
        let close = s.ink_windows.close.as_ref().map(|c| &c.0);
        for control in [s.walkthrough_column_window.as_ref(), bar, close]
            .into_iter()
            .flatten()
        {
            control.raise();
        }
        if Instant::now() > until {
            s.ink_windows.raise_until = None;
        }
    }
}

/// The points across a display that the bar may use.
fn room(bounds: Rect, scale: f64, zoom: f32) -> f32 {
    ((f64::from(bounds.width) / scale) as f32 - 2.0 * EDGE) / zoom
}

fn sync_region_close(
    s: &mut AppState,
    displays: &[ow_walkthrough::live::Display],
    region: Option<(usize, Rect)>,
    exclude: bool,
    tx: &mut Tx,
) {
    let place = region.and_then(|(i, r)| {
        let d = displays.get(i)?;
        let size = (f64::from(CLOSE) * d.scale).ceil() as i32;
        let gap = (3.0 * d.scale) as i32;
        Some((
            d.bounds.x + (r.right() - size).clamp(0, (d.bounds.width - size).max(0)),
            d.bounds.y + (r.y - size - gap).max(0),
        ))
    });
    match (&mut s.ink_windows.close, place) {
        (Some((handle, _)), None) => {
            handle.close();
            s.ink_windows.close = None;
        }
        (Some((handle, at)), Some(place)) => {
            if *at != place {
                handle.set_position(place);
                *at = place;
            }
        }
        (None, Some(place)) => {
            let handle = tx.open_shared_window(
                SharedWindowSpec::new(
                    "ink-region-close",
                    "RustyWhisper Live Ink Region",
                    (CLOSE, CLOSE),
                    region_close_window,
                )
                .options(options(place))
                .poll(crate::poll)
                .on_focus(control_focus)
                .open_inactive(),
            );
            keep_out_of_screenshots(&handle, exclude);
            s.ink_windows.close = Some((handle, place));
            s.ink_windows.raise_until = Some(Instant::now() + RAISE_FOR);
        }
        (None, None) => {}
    }
}

/// Follow a monitor that was plugged in, removed or rescaled.
fn watch_displays(s: &mut AppState, live: &Arc<LiveInk>) {
    const EVERY: Duration = Duration::from_millis(1500);
    let due = s
        .ink_windows
        .checked_displays
        .is_none_or(|at| at.elapsed() > EVERY);
    if due {
        let first = s.ink_windows.checked_displays.is_none();
        s.ink_windows.checked_displays = Some(Instant::now());
        if !first && let Some(b) = s.backend.clone() {
            b.refresh_ink_displays(Arc::clone(live));
        }
    }
}

/// The displays changed under the session. Build its windows again.
pub fn displays_changed(s: &mut AppState) {
    if let Some(ink) = &mut s.ink_session {
        ink.drop_draft();
    }
    s.ink_windows.close_all();
    s.ink_windows.armed = false;
}

fn canvas_focus(s: &mut AppState, focused: bool, tx: &mut Tx) {
    let screen = tx.window_key().and_then(screen_of);
    if focused {
        s.ink_windows.focused = screen;
        s.ink_windows.blurred_at = None;
        s.ink_windows.raise_until = Some(Instant::now() + RAISE_FOR);
        if s.ink_session.as_ref().is_some_and(|i| i.label.is_some()) {
            tx.focus("ink-label", false);
        }
    } else if s.ink_windows.focused == screen {
        s.ink_windows.focused = None;
        s.ink_windows.blurred_at = Some(Instant::now());
    }
    tx.wake_after(Duration::ZERO);
}

/// Clicking a control takes the keyboard from the canvas. `apply` hands it back once the click has
/// done its work, because losing the keyboard in the middle of a click would cancel it.
fn control_focus(s: &mut AppState, focused: bool, tx: &mut Tx) {
    s.ink_windows.controls_focused = focused;
    if focused {
        s.ink_windows.blurred_at = None;
    } else if s.ink_windows.focused.is_none() {
        s.ink_windows.blurred_at = Some(Instant::now());
    }
    tx.wake_after(Duration::ZERO);
}

/// Send keys to the canvas under the pointer.
fn focus_canvas(s: &AppState, live: &LiveInk) {
    let at = pointer().and_then(|p| live.board().pointed(p)).unwrap_or(0);
    if let Some(Some(canvas)) = s.ink_windows.canvases.get(at) {
        canvas.handle.focus();
    }
}

fn screen_of(key: &str) -> Option<usize> {
    key.strip_prefix("ink-")?.parse().ok()
}

// ---- keys ----

fn on_ink_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(ink) = &s.ink_session else {
        return false;
    };
    let v = ink.live.view(None);
    let screen = tx.window_key().and_then(screen_of);
    if ev.key == Key::Escape {
        perform(s, None, Action::Drop, tx);
        return true;
    }
    if ink.label.is_some() {
        // Letters belong to the label. Enter keeps it.
        if ev.key == Key::Enter {
            commit_label(s, tx);
            return true;
        }
        return false;
    }
    let drawing = ink.draft.is_some();
    let letter = match &ev.key {
        Key::Command(c) => Some(c.to_ascii_lowercase()),
        Key::Text(t) if t.chars().count() == 1 => t.chars().next().map(|c| c.to_ascii_lowercase()),
        _ => None,
    };
    if ev.mods.ctrl || ev.mods.cmd {
        let action = match letter {
            Some('z') if ev.mods.shift => Action::Redo,
            Some('z') => Action::Undo,
            Some('y') => Action::Redo,
            _ => return false,
        };
        if !v.auto_mode {
            perform(s, None, action, tx);
        }
        return true;
    }
    if ev.mods.alt || ev.mods.shift || drawing {
        return false;
    }
    if !v.auto_mode && (ev.key == Key::Enter || letter == Some(' ')) {
        perform(s, screen, Action::Capture, tx);
        return true;
    }
    let tool = match letter {
        Some('a') => Tool::Arrow,
        Some('b') => Tool::Box,
        Some('o') => Tool::Ellipse,
        Some('p') => Tool::Pen,
        Some('h') => Tool::Highlight,
        Some('t') => Tool::Text,
        Some('n') => Tool::Step,
        Some('r') => Tool::Redact,
        Some('c') => {
            perform(s, None, Action::Clear, tx);
            return true;
        }
        Some('k') => {
            perform(s, None, Action::Keep { enabled: !v.keep }, tx);
            return true;
        }
        Some('s') => {
            let enabled = !v.snap_edges;
            perform(s, None, Action::SnapEdges { enabled }, tx);
            return true;
        }
        Some(c @ '1'..='4') => {
            let index = c as usize - '1' as usize;
            perform(s, None, Action::Color { index }, tx);
            return true;
        }
        _ => return false,
    };
    // A letter always leaves its tool in hand. Only the button puts it down again.
    if v.tool != Some(tool) {
        perform(s, None, Action::Tool { tool }, tx);
    }
    true
}

// ---- drawing ----

/// A display's own rectangles in points.
fn points(r: Rect, scale: f64) -> [f32; 4] {
    [
        (f64::from(r.x) / scale) as f32,
        (f64::from(r.y) / scale) as f32,
        (f64::from(r.width) / scale) as f32,
        (f64::from(r.height) / scale) as f32,
    ]
}

fn magnetic(v: &View, canvas: &Canvas, tool: Tool, p: PointF) -> PointF {
    if !v.snap_edges || !matches!(tool, Tool::Arrow | Tool::Box | Tool::Ellipse) {
        return p;
    }
    let whole = Rect::new(0, 0, canvas.width, canvas.height);
    let edges: Vec<Rect> = std::iter::once(&whole)
        .chain(&canvas.targets)
        .map(|r| {
            let [x, y, w, h] = points(*r, canvas.scale);
            Rect::new(
                x.round() as i32,
                y.round() as i32,
                w.round() as i32,
                h.round() as i32,
            )
        })
        .collect();
    snap::snap_point(p, &edges)
}

fn window_at(canvas: &Canvas, x: f32, y: f32) -> Option<Rect> {
    let p = Point::new(
        (f64::from(x) * canvas.scale) as i32,
        (f64::from(y) * canvas.scale) as i32,
    );
    canvas.targets.iter().find(|r| r.contains(p)).copied()
}

/// The pointer on a canvas while a tool is up.
fn drag(s: &mut AppState, screen: usize, d: &Drag, tx: &mut Tx) {
    let Some(ink) = &s.ink_session else {
        return;
    };
    let v = ink.live.view(Some(screen));
    let (Some(tool), Some(canvas), false) = (v.tool, &v.canvas, v.busy) else {
        return;
    };
    if d.phase == Phase::Down && ink.label.is_some() {
        commit_label(s, tx);
        return;
    }
    let raw = PointF::new(
        f64::from(d.x.clamp(0.0, d.w)),
        f64::from(d.y.clamp(0.0, d.h)),
    );
    let bounds = RectF::new(0.0, 0.0, f64::from(d.w), f64::from(d.h));
    let pinned = d.press_mods.ctrl || d.press_mods.cmd;
    let at = magnetic(&v, canvas, tool, raw);
    match tool {
        Tool::Window => {
            let hit = window_at(canvas, d.x, d.y);
            let same = window_at(canvas, d.start_x, d.start_y) == hit;
            if d.phase == Phase::Up && !d.cancelled() && hit.is_some() && same {
                draw(s, screen, tool, vec![raw], String::new(), false, tx);
                if let Some(ink) = &mut s.ink_session {
                    ink.hover = None;
                }
            }
        }
        Tool::Region => region_drag(s, screen, d, raw, tx),
        Tool::Step => {
            if d.phase == Phase::Down {
                draw(s, screen, tool, vec![at], String::new(), pinned, tx);
            }
        }
        Tool::Text => {
            if d.phase == Phase::Down {
                open_label(s, screen, raw, d.h, pinned, tx);
            }
        }
        _ => match d.phase {
            Phase::Down => {
                let Some(mark) = tool.draft(at, v.color, v.infill, v.redact_style) else {
                    return;
                };
                refresh_covers(s, Some(screen));
                apply(s, Some(screen), Action::Begin, tx);
                if let Some(ink) = &mut s.ink_session {
                    ink.draft = Some(InkDraft {
                        screen,
                        mark,
                        pinned,
                    });
                }
            }
            Phase::Move | Phase::Up => {
                let Some(ink) = &mut s.ink_session else {
                    return;
                };
                let Some(draft) = &mut ink.draft else {
                    return;
                };
                snap::extend_draft(&mut draft.mark, at, d.press_mods.shift, Some(bounds));
                if d.phase == Phase::Move {
                    return;
                }
                let Some(draft) = ink.draft.take() else {
                    return;
                };
                if d.cancelled() || !snap::meaningful(&draft.mark) {
                    apply(s, Some(screen), Action::Abort, tx);
                    return;
                }
                let points = mark_points(draft.mark);
                draw(
                    s,
                    screen,
                    tool,
                    points,
                    String::new(),
                    draft.pinned || pinned,
                    tx,
                );
            }
        },
    }
}

fn region_drag(s: &mut AppState, screen: usize, d: &Drag, at: PointF, tx: &mut Tx) {
    let start = PointF::new(f64::from(d.start_x), f64::from(d.start_y));
    let Some(ink) = &mut s.ink_session else {
        return;
    };
    let auto = ink.live.auto;
    let r = RectF::from_points(start, at);
    ink.region_draft = Some((
        screen,
        [r.x as f32, r.y as f32, r.width as f32, r.height as f32],
    ));
    if d.phase == Phase::Up {
        ink.region_draft = None;
        if !d.cancelled() {
            draw(
                s,
                screen,
                Tool::Region,
                vec![start, at],
                String::new(),
                false,
                tx,
            );
            // In Manual Mode, dragging an Area immediately captures Step 1 and locks the area
            // for 1-click repeat snaps (hold Shift to only lock the frame without snapping yet).
            let locked = s
                .ink_session
                .as_ref()
                .is_some_and(|i| i.live.board().region.is_some());
            if !auto && locked && !d.press_mods.shift {
                perform(s, Some(screen), Action::Capture, tx);
            }
        }
    }
}

fn mark_points(mark: Annotation) -> Vec<PointF> {
    match mark {
        Annotation::Arrow { start, end, .. }
        | Annotation::Box { start, end, .. }
        | Annotation::Ellipse { start, end, .. }
        | Annotation::Redact { start, end, .. }
        | Annotation::Blur { start, end, .. } => vec![start, end],
        Annotation::FreehandPen { points, .. } | Annotation::Highlight { points, .. } => points,
        Annotation::StepNumber { center, .. } => vec![center],
        Annotation::TextLabel { pos, .. } => vec![pos],
    }
}

fn draw(
    s: &mut AppState,
    screen: usize,
    tool: Tool,
    points: Vec<PointF>,
    text: String,
    pinned: bool,
    tx: &mut Tx,
) {
    apply(
        s,
        Some(screen),
        Action::Draw {
            tool,
            points,
            text,
            pinned,
        },
        tx,
    );
}

fn open_label(s: &mut AppState, screen: usize, at: PointF, h: f32, pinned: bool, tx: &mut Tx) {
    apply(s, Some(screen), Action::Begin, tx);
    if let Some(ink) = &mut s.ink_session {
        let y = (at.y as f32 - LABEL_H / 2.0).clamp(0.0, (h - LABEL_H).max(0.0));
        let mut edit = TextEdit::new("");
        edit.focused = true;
        ink.label = Some(InkLabel {
            screen,
            at: [at.x as f32, y],
            pinned,
            edit,
        });
    }
}

fn commit_label(s: &mut AppState, tx: &mut Tx) {
    let Some(label) = s.ink_session.as_mut().and_then(|i| i.label.take()) else {
        return;
    };
    let words = label.edit.text.trim().to_owned();
    if words.is_empty() {
        apply(s, Some(label.screen), Action::Abort, tx);
        return;
    }
    let at = PointF::new(f64::from(label.at[0]), f64::from(label.at[1]));
    draw(
        s,
        label.screen,
        Tool::Text,
        vec![at],
        words,
        label.pinned,
        tx,
    );
}

// ---- views ----

fn canvas_window(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let t = crate::theme::theme_for_state(s, cx.system_dark());
    let screen = cx.window_key().and_then(screen_of).unwrap_or(0);
    canvas_surface(s, &t, screen, cx.window_size().into())
}

fn bar_window(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let t = crate::theme::theme_for_state(s, cx.system_dark());
    let zoom = zoom(s);
    cx.zoom(zoom);
    let Some(ink) = &s.ink_session else {
        return el();
    };
    let room = {
        let board = ink.live.board();
        let home = &board.displays[0];
        room(home.bounds, home.scale, zoom)
    };
    ink_bar::bar_window(ink, &t, room)
}

fn region_close_window(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let t = crate::theme::theme_for_state(s, cx.system_dark());
    region_close(&t)
}

fn region_close(t: &Theme) -> El {
    el().key("ink-region-close")
        .role("button")
        .label("Close region and capture the whole screen")
        .help("Close region · capture the whole screen")
        .size(CLOSE, CLOSE)
        .center()
        .radius(6.0)
        .fill(t.pill.alpha(1.0))
        .hover_fill(t.hover)
        .border(1.0, t.pill_border)
        .cursor(Cursor::Pointer)
        .on_press(|s: &mut AppState, tx: &mut Tx| perform(s, None, Action::ClearRegion, tx))
        .child(icon(&crate::icons::INK_DROP, 20.0).color(t.text))
}

/// A canvas with the bar and region control on it, as they appear together on a real screen.
#[must_use]
pub fn ink_surface(s: &AppState, t: &Theme, size: [f32; 2]) -> El {
    let Some(ink) = &s.ink_session else {
        return el();
    };
    let room = size[0] - 2.0 * EDGE;
    let active_tool = ink.live.board().tool;
    let [ww, wh] = ink_bar::window_size(
        ink.live.auto,
        room,
        active_tool,
        ink.live.standalone(),
        ink.delay_open,
    );
    let mut root = el()
        .w_full()
        .h_full()
        .child(canvas_surface(s, t, 0, size))
        .child(
            el().absolute(((size[0] - ww) / 2.0).round(), EDGE)
                .size(ww, wh)
                .child(ink_bar::bar_window(ink, t, room)),
        );
    if let Some((_, r)) = ink.live.board().region {
        root = root.child(region_close(t).absolute(
            r.right() as f32 - CLOSE,
            (r.y as f32 - CLOSE - 3.0).max(0.0),
        ));
    }
    root
}

/// The bar alone, exactly as its window holds it.
#[must_use]
pub fn bar_preview(s: &AppState, t: &Theme, size: [f32; 2]) -> El {
    s.ink_session
        .as_ref()
        .map_or_else(el, |ink| ink_bar::bar_window(ink, t, size[0]))
}

fn canvas_surface(s: &AppState, t: &Theme, screen: usize, size: [f32; 2]) -> El {
    let Some(ink) = &s.ink_session else {
        return el();
    };
    let v = ink.live.view(Some(screen));
    let Some(canvas) = &v.canvas else {
        return el();
    };
    let armed = v.tool.is_some();
    let mut marks: Vec<Annotation> = canvas
        .marks
        .iter()
        .map(ow_walkthrough::live::Mark::vector)
        .collect();
    if let Some(d) = ink.draft.as_ref().filter(|d| d.screen == screen) {
        marks.push(d.mark.clone());
    }
    let hover = ink
        .hover
        .filter(|(i, _)| *i == screen && v.tool == Some(Tool::Window))
        .map(|(_, r)| points(r, canvas.scale));
    let region = ink
        .region_draft
        .filter(|(i, _)| *i == screen)
        .map(|(_, r)| r)
        .or_else(|| canvas.region.map(|r| points(r, canvas.scale)));

    let mut root = el().key("ink-canvas").w_full().h_full();
    if armed {
        // Windows lets the pointer through pixels that are completely clear.
        root = root.fill(Color::BLACK.alpha(1.0 / 255.0));
    }
    // Keys keep one mark's fill from carrying over to the next when the list changes.
    root = root.children(marks.iter().enumerate().filter_map(|(i, mark)| {
        cover(s, screen, mark, size).map(|el| el.key(format!("ink-cover-{i}")))
    }));
    let accent = t.accent;
    let shapes = marks.clone();
    root = root.child(
        canvas_with(move |_, _| {
            let mut shape = Shape::new();
            for mark in &shapes {
                shape = paint(shape, mark);
            }
            if let Some(r) = region {
                shape = frame(shape, r);
            }
            if let Some(r) = hover {
                shape = frame(shape.rect(r, accent.alpha(28.0 / 255.0)), r);
            }
            shape.view_box(size[0], size[1])
        })
        .key("ink-shapes")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .a11y_hidden(),
    );
    root = root.children(
        marks
            .iter()
            .enumerate()
            .filter_map(|(i, mark)| mark_text(mark).map(|el| el.key(format!("ink-text-{i}")))),
    );
    if armed {
        root = root.child(input_layer(&v, screen));
    }
    if let Some(label) = ink.label.as_ref().filter(|l| l.screen == screen) {
        root = root.child(label_editor(label, v.color, size[0]));
    }
    if screen == 0 && armed {
        let hint = match v.tool {
            Some(Tool::Region) => Some("Drag a capture region · Esc to cancel"),
            Some(Tool::Window) => Some("Click a window to capture · Esc to cancel"),
            _ => None,
        };
        let zoom = zoom(s);
        let bar = ink_bar::bar_size(ink.live.auto, (size[0] - 2.0 * EDGE) / zoom)[1] * zoom;
        root = root.children(hint.map(|words| badge(t, words, bar + 2.0 * EDGE)));
    }
    if let Some(error) = s.wt_deep.ink_error.as_ref().filter(|_| screen == 0) {
        root = root.child(
            badge(t, &format!("{error} · Dismiss"), 100.0)
                .key("ink-error")
                .on_press(|s: &mut AppState| s.wt_deep.ink_error = None),
        );
    }
    root
}

fn input_layer(v: &View, screen: usize) -> El {
    let cursor = match v.tool {
        Some(Tool::Window) => Cursor::Pointer,
        Some(Tool::Text) => Cursor::Text,
        _ => Cursor::Crosshair,
    };
    let layer = el()
        .key("ink-hit")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .cursor(cursor)
        .on_drag(move |s: &mut AppState, d: &mut Drag, tx: &mut Tx| drag(s, screen, d, tx))
        .on_secondary_press(|s: &mut AppState, _, tx: &mut Tx| {
            perform(s, None, Action::Drop, tx);
        });
    if v.tool != Some(Tool::Window) {
        return layer;
    }
    layer.on_pointer_move_local(move |s: &mut AppState, p, _: &mut Tx| {
        if let Some(ink) = &mut s.ink_session {
            let canvas = ink.live.view(Some(screen)).canvas;
            ink.hover = canvas
                .and_then(|c| window_at(&c, p.x, p.y))
                .map(|r| (screen, r));
        }
    })
}

fn badge(t: &Theme, words: &str, top: f32) -> El {
    row()
        .key("ink-hint")
        .pin(Some(0.0), Some(top), Some(0.0), None)
        .justify_center()
        .child(
            row()
                .h(24.0)
                .px(9.0)
                .center_y()
                .radius(7.0)
                .fill(t.pill.alpha(1.0))
                .border(1.0, t.pill_border)
                .child(
                    text(words.to_owned())
                        .font(font(12.0, 400.0))
                        .color(t.text)
                        .max_lines(1),
                ),
        )
}

/// The editor for a label, drawn as the tag it becomes.
fn label_editor(label: &InkLabel, index: usize, width: f32) -> El {
    let tag = snap::SWATCHES[index].color;
    let ink = color(snap::ink_for(tag));
    let shown = if label.edit.text.is_empty() {
        "Label"
    } else {
        &label.edit.text
    };
    let wide = shown.chars().count() as f32 * 9.6 + 28.0;
    let left = label.at[0].min(width - 56.0).max(0.0);
    row()
        .key("ink-label-tag")
        .absolute(left, label.at[1])
        .size(wide.clamp(56.0, (width - left - 8.0).max(56.0)), LABEL_H)
        .px(8.0)
        .center_y()
        .radius(6.0)
        .fill(color(tag))
        .child(
            text_input(&label.edit, font(16.0, 600.0).lh(22.0))
                .key("ink-label")
                .label("Text label")
                .single_line()
                .no_focus_ring()
                .grow(1.0)
                .min_w(0.0)
                .color(ink)
                .placeholder("Label", ink.alpha(0.6))
                .on_edit_opt(|s: &mut AppState| {
                    s.ink_session
                        .as_mut()
                        .and_then(|i| i.label.as_mut())
                        .map(|l| &mut l.edit)
                }),
        )
}

/// Words on a mark: a step's number or a label's text.
fn mark_text(mark: &Annotation) -> Option<El> {
    match mark {
        Annotation::StepNumber {
            center,
            number,
            color: tag,
        } => Some(
            el().absolute(center.x as f32 - 13.0, center.y as f32 - 13.0)
                .size(26.0, 26.0)
                .center()
                .child(
                    text(number.to_string())
                        .font(font(if *number >= 100 { 11.0 } else { 14.0 }, 700.0))
                        .color(color(snap::ink_for(*tag))),
                ),
        ),
        Annotation::TextLabel {
            pos,
            text: words,
            color: tag,
            ..
        } => Some(
            row()
                .absolute(pos.x as f32, pos.y as f32)
                .h(LABEL_H)
                .px(8.0)
                .center_y()
                .radius(6.0)
                .fill(color(*tag))
                .child(
                    text(words.clone())
                        .font(font(16.0, 600.0))
                        .color(color(snap::ink_for(*tag)))
                        .max_lines(1),
                ),
        ),
        _ => None,
    }
}

/// Blur and Pixelate show the hidden pixels only inside the mark.
fn cover(s: &AppState, screen: usize, mark: &Annotation, size: [f32; 2]) -> Option<El> {
    let Annotation::Redact { start, end, style } = mark else {
        return None;
    };
    if *style == SnapRedactStyle::Blackout {
        return None;
    }
    let r = RectF::from_points(*start, *end);
    let [x, y, w, h] = [r.x as f32, r.y as f32, r.width as f32, r.height as f32];
    let patch = el()
        .absolute(x, y)
        .size(w, h)
        .fill(Color::srgb_u8(118, 122, 130))
        .clip_rounded(0.0);
    let Some(pixels) = s.media.pixels(&cover_key(screen, *style)) else {
        // Until the picture is ready the cover is plain, never clear.
        return Some(patch);
    };
    Some(
        patch.child(
            el().absolute(-x, -y)
                .size(size[0], size[1])
                .pixels_fit(pixels, SurfaceFit::Stretch),
        ),
    )
}

fn xy(p: PointF) -> [f32; 2] {
    [p.x as f32, p.y as f32]
}

fn ellipse(center: [f32; 2], rx: f32, ry: f32) -> Vec<[f32; 2]> {
    (0..=72)
        .map(|i| {
            let a = std::f32::consts::TAU * i as f32 / 72.0;
            [center[0] + rx * a.cos(), center[1] + ry * a.sin()]
        })
        .collect()
}

fn rounded_outline(r: RectF, radius: f64) -> Vec<[f32; 2]> {
    let radius = radius.min(r.width / 2.0).min(r.height / 2.0);
    let corners = [
        (r.right() - radius, r.y + radius, -90.0_f64),
        (r.right() - radius, r.bottom() - radius, 0.0),
        (r.x + radius, r.bottom() - radius, 90.0),
        (r.x + radius, r.y + radius, 180.0),
    ];
    let mut out = Vec::with_capacity(29);
    for (cx, cy, from) in corners {
        for i in 0..=6 {
            let a = (from + 15.0 * f64::from(i)).to_radians();
            out.push([
                (cx + radius * a.cos()) as f32,
                (cy + radius * a.sin()) as f32,
            ]);
        }
    }
    out.push(out[0]);
    out
}

fn paint(shape: Shape, mark: &Annotation) -> Shape {
    let tint = f32::from(BOX_FILL_ALPHA) / 255.0;
    match mark {
        Annotation::Arrow {
            start,
            end,
            color: c,
            width,
        } => {
            let Some((shaft, [tip, left, notch, right])) =
                snap::arrow_shape(*start, *end, *width, 1.0)
            else {
                return shape;
            };
            let shaft: Vec<_> = shaft.into_iter().map(xy).collect();
            shape
                .stroke(shaft, *width as f32, color(*c))
                .fill(vec![xy(tip), xy(left), xy(notch), xy(right)], color(*c))
        }
        Annotation::Box {
            start,
            end,
            color: c,
            width,
            infill,
        } => {
            let r = RectF::from_points(*start, *end);
            let rect = [r.x as f32, r.y as f32, r.width as f32, r.height as f32];
            let shape = if *infill {
                shape.rounded_rect(rect, BOX_RADIUS as f32, color(*c).alpha(tint))
            } else {
                shape
            };
            shape.stroke(rounded_outline(r, BOX_RADIUS), *width as f32, color(*c))
        }
        Annotation::Ellipse {
            start,
            end,
            color: c,
            width,
            infill,
        } => {
            let r = RectF::from_points(*start, *end);
            let center = [(r.x + r.width / 2.0) as f32, (r.y + r.height / 2.0) as f32];
            let line = ellipse(center, r.width as f32 / 2.0, r.height as f32 / 2.0);
            let shape = if *infill {
                shape.fill(line.clone(), color(*c).alpha(tint))
            } else {
                shape
            };
            shape.stroke(line, *width as f32, color(*c))
        }
        Annotation::FreehandPen {
            points,
            color: c,
            width,
        } => stroke(shape, points, *width, color(*c)),
        Annotation::Highlight {
            points,
            color: c,
            width,
        } => stroke(
            shape,
            points,
            *width,
            color(*c).alpha(f32::from(HIGHLIGHTER_ALPHA) / 255.0),
        ),
        Annotation::StepNumber {
            center, color: c, ..
        } => {
            let ring = (STEP_RADIUS + STEP_RING / 2.0) as f32;
            shape
                .fill(ellipse(xy(*center), ring, ring), Color::WHITE)
                .fill(ellipse(xy(*center), ring - 2.0, ring - 2.0), color(*c))
        }
        Annotation::Redact {
            start,
            end,
            style: SnapRedactStyle::Blackout,
        } => {
            let r = RectF::from_points(*start, *end);
            shape.rect(
                [r.x as f32, r.y as f32, r.width as f32, r.height as f32],
                color(snap::REDACTION_COLOR),
            )
        }
        // Drawn by `cover` and `mark_text`.
        Annotation::Redact { .. } | Annotation::Blur { .. } | Annotation::TextLabel { .. } => shape,
    }
}

fn stroke(shape: Shape, points: &[PointF], width: f64, c: Color) -> Shape {
    if let [only] = points {
        let r = width as f32 / 2.0;
        return shape.fill(ellipse(xy(*only), r, r), c);
    }
    shape.stroke(
        points.iter().copied().map(xy).collect::<Vec<_>>(),
        width as f32,
        c,
    )
}

/// A crisp white frame with viewfinder corners, which reads on light and dark.
fn frame(shape: Shape, [x, y, w, h]: [f32; 4]) -> Shape {
    let white = Color::WHITE.alpha(235.0 / 255.0);
    let ring = |shape: Shape, out: f32, width: f32, c: Color| {
        let (l, t, r, b) = (x - out, y - out, x + w + out, y + h + out);
        shape.stroke(vec![[l, t], [r, t], [r, b], [l, b], [l, t]], width, c)
    };
    let mut shape = ring(shape, 1.5, 1.0, Color::BLACK.alpha(90.0 / 255.0));
    shape = ring(shape, 0.5, 1.0, white);
    let reach = 11.0_f32.min(w / 2.0).min(h / 2.0);
    let (l, t, r, b) = (x - 2.0, y - 2.0, x + w + 2.0, y + h + 2.0);
    for (cx, cy, dx, dy) in [
        (l, t, 1.0, 1.0),
        (r, t, -1.0, 1.0),
        (l, b, 1.0, -1.0),
        (r, b, -1.0, -1.0),
    ] {
        shape = shape.stroke(
            vec![[cx, cy + dy * reach], [cx, cy], [cx + dx * reach, cy]],
            3.0,
            white,
        );
    }
    shape
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_core::WalkthroughSnapMode as Mode;
    use ow_walkthrough::snap_session::Source;
    use rune::{Env, Runtime};

    fn stage(s: &AppState, cx: &mut Cx<AppState>) -> El {
        ink_surface(
            s,
            &crate::theme::theme_for_state(s, true),
            cx.window_size().into(),
        )
    }

    fn drawing(id: &str, auto: bool, delay: u16) -> Runtime<AppState> {
        let mut state = crate::default_offline_state();
        state.ink_session = Some(InkSession::demo(id, auto, delay));
        let mut rt = Runtime::new(state, stage, (1440.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    fn press(rt: &mut Runtime<AppState>, key: &str) {
        rt.frame(0.1);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("Missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.1);
    }

    fn pull(rt: &mut Runtime<AppState>, from: (f32, f32), to: (f32, f32)) {
        rt.pointer_down(from.0, from.1);
        rt.pointer_move(to.0, to.1);
        rt.pointer_up(to.0, to.1);
        rt.frame(0.1);
    }

    fn key(rt: &mut Runtime<AppState>, key: Key) {
        let ev = KeyEvent {
            key,
            mods: Default::default(),
        };
        rt.update(|s, tx| {
            on_ink_key(s, &ev, tx);
        });
        rt.frame(0.1);
    }

    fn live(rt: &Runtime<AppState>) -> Arc<LiveInk> {
        Arc::clone(&rt.state.ink_session.as_ref().expect("a session").live)
    }

    fn tool(rt: &Runtime<AppState>) -> Option<Tool> {
        live(rt).view(None).tool
    }

    /// Let the session run on its own until `done`.
    fn run_until(rt: &mut Runtime<AppState>, done: impl Fn(&LiveInk) -> bool) {
        let live = live(rt);
        let from = Instant::now();
        while !done(&live) {
            assert!(from.elapsed() < Duration::from_secs(5), "nothing happened");
            rt.update(|s, tx| {
                step(s, tx);
            });
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn nothing_is_armed_until_a_tool_is_picked_and_esc_keeps_the_bar() {
        let mut rt = drawing("wt", true, 0);
        assert_eq!(tool(&rt), None);
        press(&mut rt, "ink-tool-arrow");
        assert_eq!(tool(&rt), Some(Tool::Arrow));
        press(&mut rt, "ink-tool-arrow");
        assert_eq!(tool(&rt), None);
        key(&mut rt, Key::Text("b".into()));
        assert_eq!(tool(&rt), Some(Tool::Box));
        key(&mut rt, Key::Escape);
        assert_eq!(tool(&rt), None);
        key(&mut rt, Key::Escape);
        assert!(rt.state.ink_session.is_some());
    }

    #[test]
    fn an_auto_mode_mark_takes_the_screenshot_and_auto_drops_tool() {
        let mut rt = drawing("wt", true, 0);
        press(&mut rt, "ink-tool-pen");
        pull(&mut rt, (300.0, 300.0), (500.0, 420.0));
        assert!(live(&rt).board().has_marks());
        run_until(&mut rt, |live| !live.board().has_marks());
        // Auto Mode drops the tool once capture lands so clicks go back to the user's app.
        assert_eq!(tool(&rt), None);
    }

    #[test]
    fn auto_hold_chip_toggles_click_capture_hold() {
        let mut rt = drawing("wt", true, 0);
        assert!(!live(&rt).auto_held());
        press(&mut rt, "ink-auto-hold");
        assert!(live(&rt).auto_held());
        press(&mut rt, "ink-auto-hold");
        assert!(!live(&rt).auto_held());
    }

    #[test]
    fn the_delay_chip_cancels_only_the_screenshot() {
        let mut rt = drawing("wt", true, 5);
        press(&mut rt, "ink-tool-pen");
        pull(&mut rt, (300.0, 300.0), (500.0, 420.0));
        assert!(live(&rt).view(None).countdown_ms > 0);
        press(&mut rt, "ink-delay-cancel");
        assert_eq!(live(&rt).view(None).countdown_ms, 0);
        assert_eq!(tool(&rt), Some(Tool::Pen));
    }

    #[test]
    fn manual_marks_stay_until_the_camera_and_a_typed_label_counts() {
        let mut rt = drawing("wt", false, 0);
        press(&mut rt, "ink-tool-text");
        pull(&mut rt, (400.0, 400.0), (400.0, 400.0));
        rt.paste("Hi");
        rt.frame(0.1);
        let typed = |rt: &Runtime<AppState>| {
            let label = rt.state.ink_session.as_ref()?.label.as_ref()?;
            Some(label.edit.text.clone())
        };
        assert_eq!(typed(&rt).as_deref(), Some("Hi"));
        rt.update(|s, tx| perform(s, None, Action::Tool { tool: Tool::Text }, tx));
        assert!(!live(&rt).board().has_marks());

        press(&mut rt, "ink-tool-text");
        pull(&mut rt, (400.0, 400.0), (400.0, 400.0));
        rt.paste("Hi");
        rt.frame(0.1);
        // A click elsewhere keeps the label and does not start another.
        pull(&mut rt, (800.0, 600.0), (800.0, 600.0));
        assert_eq!(typed(&rt), None);
        let marks = live(&rt).view(Some(0)).canvas.unwrap().marks;
        assert!(matches!(marks[0].vector(), Annotation::TextLabel { text, .. } if text == "Hi"));

        rt.update(|s, tx| perform(s, Some(0), Action::Capture, tx));
        run_until(&mut rt, |live| !live.board().has_marks());
    }

    #[test]
    fn a_picked_region_shows_its_close_button() {
        let mut rt = drawing("wt", true, 0);
        press(&mut rt, "ink-region");
        pull(&mut rt, (200.0, 200.0), (900.0, 700.0));
        assert_eq!(tool(&rt), None);
        assert_eq!(
            live(&rt).board().region,
            Some((0, Rect::new(200, 200, 700, 500)))
        );
        press(&mut rt, "ink-region-close");
        assert_eq!(live(&rt).board().region, None);
    }

    #[test]
    fn screenshot_requests_go_through_the_bar() {
        let mut rt = drawing("wt", false, 0);
        let mut req = Request::new(None, Source::Panel, Mode::Screen, None);
        rt.update(|s, tx| assert!(!route(s, &req, tx), "another recording's request"));
        req.walkthrough_id = Some("wt".into());
        rt.update(|s, tx| assert!(route(s, &req, tx)));
        // Choosing Region still opens the frozen-screen picker.
        req.chosen = true;
        req.mode = Mode::Region;
        rt.update(|s, tx| assert!(!route(s, &req, tx)));
    }

    #[test]
    fn a_bar_with_no_recording_closes_from_its_x() {
        let mut rt = drawing(crate::live_ink::STANDALONE, false, 0);
        press(&mut rt, "ink-tool-arrow");
        press(&mut rt, "ink-drop");
        assert_eq!(tool(&rt), None);
        press(&mut rt, "ink-drop");
        assert!(rt.state.ink_session.is_none());
    }
}
