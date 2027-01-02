//! Live desktop ink is vector data until a shot is kept. Points are in logical
//! coordinates relative to one display. Only the selected physical crop is read.
use crate::snap::{Annotation, Point, PointF, Rect, RgbaImage, SWATCHES, paint_annotations};
use ow_core::{WalkthroughSettings, settings::SnapRedactStyle};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum Tool {
    Pen,
    Arrow,
    Box,
    Ellipse,
    Highlight,
    Text,
    Step,
    Redact,
    Region,
    Window,
}

impl Tool {
    /// The mark a drag with this tool starts, or `None` for tools placed by a click.
    #[must_use]
    pub fn draft(
        self,
        start: PointF,
        color: usize,
        fill: bool,
        style: SnapRedactStyle,
    ) -> Option<Annotation> {
        let color = SWATCHES[color].color;
        Some(match self {
            Self::Arrow => Annotation::arrow(start, start, color),
            Self::Box => Annotation::rect_box(start, start, color, fill),
            Self::Ellipse => Annotation::ellipse(start, start, color, fill),
            Self::Pen => Annotation::freehand_pen(vec![start], color),
            Self::Highlight => Annotation::highlight(vec![start], color),
            Self::Redact => Annotation::Redact {
                start,
                end: start,
                style,
            },
            Self::Text | Self::Step | Self::Region | Self::Window => return None,
        })
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[cfg_attr(
    feature = "bindings",
    derive(specta::Type),
    serde(rename = "WalkthroughAction")
)]
pub enum Action {
    Tool {
        tool: Tool,
    },
    Color {
        index: usize,
    },
    Keep {
        enabled: bool,
    },
    Infill {
        enabled: bool,
    },
    RedactStyle {
        style: SnapRedactStyle,
    },
    SnapEdges {
        enabled: bool,
    },
    Delay {
        seconds: u16,
    },
    Undo,
    Redo,
    Clear,
    Drop,
    ClearRegion,
    Capture,
    Begin,
    Abort,
    Draw {
        tool: Tool,
        points: Vec<PointF>,
        text: String,
        pinned: bool,
    },
}

impl Action {
    pub fn change_setting(&self, prefs: &mut WalkthroughSettings) -> Result<bool, &'static str> {
        match self {
            Self::Keep { enabled } => prefs.walkthrough_keep_marks = *enabled,
            Self::Infill { enabled } => prefs.snap_box_infill = *enabled,
            Self::RedactStyle { style } => prefs.snap_redact_style = *style,
            Self::SnapEdges { enabled } => prefs.snap_to_edges = *enabled,
            Self::Delay { seconds } => {
                if !ow_core::settings::VALID_WALKTHROUGH_CAPTURE_DELAYS.contains(seconds) {
                    return Err("Unsupported screenshot delay.");
                }
                prefs.walkthrough_capture_delay = *seconds;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(
    feature = "bindings",
    derive(specta::Type),
    serde(rename = "WalkthroughMark")
)]
pub struct Mark {
    pub redact_style: SnapRedactStyle,
    pub tool: Tool,
    pub points: Vec<PointF>,
    pub color: usize,
    pub fill: bool,
    pub text: String,
    pub step: u32,
    pub pinned: bool,
}

impl Mark {
    #[must_use]
    pub fn vector(&self) -> Annotation {
        let a = self.points[0];
        let b = self.points[self.points.len() - 1];
        let color = SWATCHES[self.color].color;
        match self.tool {
            Tool::Arrow => Annotation::arrow(a, b, color),
            Tool::Box => Annotation::rect_box(a, b, color, self.fill),
            Tool::Ellipse => Annotation::ellipse(a, b, color, self.fill),
            Tool::Step => Annotation::step_number(a, self.step, color),
            Tool::Text => Annotation::text_label(a, &self.text, color),
            Tool::Pen => Annotation::freehand_pen(self.points.clone(), color),
            Tool::Highlight => Annotation::highlight(self.points.clone(), color),
            Tool::Redact => Annotation::Redact {
                start: a,
                end: b,
                style: self.redact_style,
            },
            Tool::Window | Tool::Region => unreachable!("A crop is never a mark"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Display {
    pub name: String,
    pub bounds: Rect,
    pub scale: f64,
    /// Unobscured window targets in local physical coordinates.
    pub targets: Vec<Rect>,
}

impl Display {
    fn crop(&self, a: PointF, b: PointF) -> Option<Rect> {
        if (a.x - b.x).abs() < 4. || (a.y - b.y).abs() < 4. {
            return None;
        }
        let px = |n: f64| (n * self.scale).round() as i32;
        let x = px(a.x.min(b.x));
        let y = px(a.y.min(b.y));
        Some(Rect::new(x, y, px(a.x.max(b.x)) - x, px(a.y.max(b.y)) - y))
    }
}

#[derive(Debug)]
pub struct Shot {
    pub screen: usize,
    pub display: Rect,
    pub display_name: String,
    pub bounds: Rect,
    scale: f64,
    marks: Vec<Annotation>,
}

impl Shot {
    pub fn paint(self, image: &mut RgbaImage) {
        let origin = PointF::new(
            f64::from(self.bounds.x - self.display.x) / self.scale,
            f64::from(self.bounds.y - self.display.y) / self.scale,
        );
        // A Retina region is specified in desktop points, but screencapture
        // returns backing pixels. Scale the ink, keeping the crop origin in points.
        let backing = f64::from(image.width) / f64::from(self.bounds.width.max(1));
        paint_annotations(image, &self.marks, self.scale * backing, origin);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Trigger {
    Manual,
    Whole,
    Drawing,
    Click,
}

#[derive(Debug, Clone, Copy)]
struct Pending {
    screen: usize,
    trigger: Trigger,
    at: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct View {
    pub redact_style: SnapRedactStyle,
    pub tool: Option<Tool>,
    pub color: usize,
    pub auto_mode: bool,
    pub keep: bool,
    pub infill: bool,
    pub snap_edges: bool,
    pub delay: u16,
    pub countdown_ms: u64,
    pub finish_text: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    pub busy: bool,
    pub has_region: bool,
    pub canvas: Option<Canvas>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Canvas {
    pub width: i32,
    pub height: i32,
    pub scale: f64,
    pub targets: Vec<Rect>,
    pub marks: Vec<Mark>,
    pub region: Option<Rect>,
    pub step: u32,
}

pub struct Board {
    pub displays: Vec<Display>,
    pub auto: bool,
    /// When true in Auto Mode, desktop clicks do not schedule automatic shots while
    /// microphone narration and manual drawing/captures remain active.
    pub auto_held: bool,
    pub tool: Option<Tool>,
    pub region: Option<(usize, Rect)>,
    /// Most recently selected capture region, retained after `ClearRegion` so
    /// the sidebar's Repeat Area control can re-shoot it after validating the display.
    pub last_region: Option<(usize, Rect)>,
    pub busy: bool,
    region_is_window: bool,
    color: usize,
    prefs: WalkthroughSettings,
    steps: Vec<u32>,
    ink: Vec<(usize, Mark)>,
    redo: Vec<(usize, Mark)>,
    pending: Option<Pending>,
    waiting: Vec<usize>,
    interacting: Option<usize>,
    expire: Option<u64>,
}

impl Board {
    pub fn new(displays: Vec<Display>, auto: bool, prefs: WalkthroughSettings) -> Self {
        Self {
            steps: vec![1; displays.len()],
            displays,
            auto,
            auto_held: false,
            prefs,
            tool: None,
            busy: false,
            color: 0,
            ink: vec![],
            redo: vec![],
            waiting: vec![],
            region: None,
            last_region: None,
            region_is_window: false,
            pending: None,
            interacting: None,
            expire: None,
        }
    }

    /// Preserve per-display history when a monitor is removed. Keep the
    /// toolbar on the same device even if the pointer moved since startup.
    pub fn update_displays(&mut self, mut next: Vec<Display>, now: u64) -> bool {
        if self.busy || next.is_empty() {
            return false;
        }
        if let Some(i) = next.iter().position(|d| d.name == self.displays[0].name) {
            next.swap(0, i);
        }
        let mapping: Vec<_> = self
            .displays
            .iter()
            .map(|old| next.iter().position(|new| new.name == old.name))
            .collect();
        let unchanged = |i: usize| {
            mapping[i].is_some_and(|j| {
                let (a, b) = (&self.displays[i], &next[j]);
                a.bounds == b.bounds && a.scale == b.scale
            })
        };
        if next.len() == self.displays.len() && (0..next.len()).all(unchanged) {
            return false;
        }
        self.region = self
            .region
            .and_then(|(i, r)| unchanged(i).then(|| (mapping[i].unwrap(), r)));
        self.last_region = self
            .last_region
            .and_then(|(i, r)| unchanged(i).then(|| (mapping[i].unwrap(), r)));
        let mut steps = vec![1; next.len()];
        for (i, index) in mapping.iter().enumerate() {
            if let Some(j) = index {
                steps[*j] = self.steps[i];
            }
        }
        for history in [&mut self.ink, &mut self.redo] {
            history.retain_mut(|(screen, _)| {
                let Some(new) = mapping[*screen] else {
                    return false;
                };
                *screen = new;
                true
            });
        }
        self.steps = steps;
        self.displays = next;
        self.cancel(now);
        true
    }

    pub fn view(&self, screen: Option<usize>, now: u64) -> View {
        let canvas = screen.map(|i| {
            let display = &self.displays[i];
            Canvas {
                width: display.bounds.width,
                height: display.bounds.height,
                scale: display.scale,
                targets: display.targets.clone(),
                step: self.steps[i],
                marks: self
                    .ink
                    .iter()
                    .filter(|(s, _)| *s == i)
                    .map(|(_, m)| m.clone())
                    .collect(),
                region: self.region.filter(|(s, _)| *s == i).map(|(_, r)| r),
            }
        });
        View {
            redact_style: self.prefs.snap_redact_style,
            tool: self.tool,
            color: self.color,
            auto_mode: self.auto,
            keep: self.prefs.walkthrough_keep_marks,
            infill: self.prefs.snap_box_infill,
            snap_edges: self.prefs.snap_to_edges,
            delay: self.prefs.walkthrough_capture_delay,
            countdown_ms: self
                .pending
                .filter(|p| {
                    self.interacting.is_none()
                        && (p.trigger == Trigger::Manual
                            || self.prefs.walkthrough_capture_delay > 0)
                })
                .map_or(0, |p| p.at.saturating_sub(now)),
            finish_text: self.tool == Some(Tool::Text)
                && self.interacting.is_some()
                && self.interacting == screen
                && self.manual_deadline().is_some(),
            can_undo: !self.auto && !self.ink.is_empty(),
            can_redo: !self.redo.is_empty(),
            busy: self.busy,
            has_region: self.region.is_some(),
            canvas,
        }
    }

    pub fn set_redact_style(&mut self, style: SnapRedactStyle) {
        self.prefs.snap_redact_style = style;
    }

    pub fn keep_marks(&self) -> bool {
        self.prefs.walkthrough_keep_marks
    }

    pub fn has_marks(&self) -> bool {
        !self.ink.is_empty()
    }

    pub fn has_ink(&self, screen: usize) -> bool {
        self.ink.iter().any(|(s, _)| *s == screen)
    }

    pub fn pointed(&self, point: Point) -> Option<usize> {
        self.displays.iter().position(|d| d.bounds.contains(point))
    }

    fn delay(&self, trigger: Trigger) -> u64 {
        let delay = u64::from(self.prefs.walkthrough_capture_delay) * 1000;
        if trigger == Trigger::Click && delay == 0 {
            crate::session::DEFAULT_AUTO_CLICK_SETTLE_MS
        } else {
            delay
        }
    }

    pub fn set_auto_held(&mut self, held: bool) {
        self.auto_held = held;
        if held && self.pending.is_some_and(|p| p.trigger == Trigger::Click) {
            self.pending = None;
        }
    }

    /// Record a capture area (in display-local physical pixels) for Repeat Area.
    pub fn record_last_region(&mut self, screen: usize, rect: Rect) {
        if let Some(d) = self.displays.get(screen) {
            let local = Rect::new(0, 0, d.bounds.width, d.bounds.height);
            let clipped = rect.intersect(local);
            if !clipped.is_empty() {
                self.last_region = Some((screen, clipped));
            }
        }
    }

    /// Validated capture area available for one-click Repeat Area.
    #[must_use]
    pub fn repeatable_region(&self) -> Option<(usize, Rect)> {
        let (screen, rect) = self.region.or(self.last_region)?;
        let d = self.displays.get(screen)?;
        let local = Rect::new(0, 0, d.bounds.width, d.bounds.height);
        let clipped = rect.intersect(local);
        (!clipped.is_empty()).then_some((screen, clipped))
    }

    /// Re-capture the active or most recently used region without reopening the crop picker.
    pub fn repeat_last_region(&mut self, now: u64) -> bool {
        if self.busy {
            return false;
        }
        let Some((screen, rect)) = self.repeatable_region() else {
            return false;
        };
        self.region = Some((screen, rect));
        if self.interacting.is_none() {
            self.tool = None;
        }
        self.pending = Some(Pending {
            screen,
            trigger: Trigger::Manual,
            at: now,
        });
        true
    }

    pub fn click(&mut self, point: Point, now: u64) -> bool {
        if !self.auto || self.auto_held || self.busy || self.tool.is_some() {
            return false;
        }
        let Some(screen) = self.region.map(|r| r.0).or_else(|| self.pointed(point)) else {
            return false;
        };
        self.pending = Some(Pending {
            screen,
            trigger: Trigger::Click,
            at: now + self.delay(Trigger::Click),
        });
        true
    }

    pub fn manual(&mut self, preferred: Option<usize>, whole: bool, at: u64) {
        if self.busy {
            return;
        }
        let target = if whole {
            None
        } else {
            self.region.map(|r| r.0)
        };
        let last = self.ink.last().map(|m| m.0);
        let screen = target
            .or(self.interacting)
            .or_else(|| preferred.filter(|s| self.has_ink(*s)))
            .or_else(|| self.ink.last().filter(|(_, m)| !m.pinned).map(|m| m.0))
            .or(preferred)
            .or(last)
            .unwrap_or(0);
        // A non-activating toolbar doesn't blur the editor. Request the
        // final text and wait for Draw or Abort before taking the shot.
        if self.interacting.is_none() {
            self.tool = None;
        }
        self.pending = Some(Pending {
            screen,
            trigger: if whole {
                Trigger::Whole
            } else {
                Trigger::Manual
            },
            at,
        });
    }

    pub fn cancel(&mut self, now: u64) {
        self.interacting = None;
        self.tool = None;
        self.pending = None;
        self.waiting.clear();
        self.expire_later(now);
    }

    /// Drop only the screenshot that is coming. The tool stays in hand.
    pub fn cancel_pending(&mut self, now: u64) {
        self.pending = None;
        self.waiting.clear();
        self.expire_later(now);
    }

    /// Whether there is a tool to put down or a screenshot to cancel.
    #[must_use]
    pub fn can_drop(&self) -> bool {
        self.tool.is_some() || self.pending.is_some()
    }

    /// Whether the capture region was picked as a window rather than dragged.
    #[must_use]
    pub fn window_picked(&self) -> bool {
        self.region.is_some() && self.region_is_window
    }

    fn expire_later(&mut self, now: u64) {
        self.expire = (self.auto && self.ink.iter().any(|(_, m)| !m.pinned)).then_some(now + 1500);
    }

    fn resume_delay(&mut self, now: u64) {
        self.interacting = None;
        if self.manual_deadline().is_some() {
            self.tool = None;
        } else if let Some(p) = self.pending {
            self.pending = Some(Pending {
                at: now + self.delay(p.trigger),
                ..p
            });
        }
    }

    pub fn apply(
        &mut self,
        screen: Option<usize>,
        action: Action,
        now: u64,
    ) -> Result<(), &'static str> {
        if self.busy {
            return Err("Wait for the screenshot to finish.");
        }
        if action.change_setting(&mut self.prefs)? {
            if matches!(action, Action::Delay { .. }) && self.interacting.is_none() {
                self.resume_delay(now);
            }
            return Ok(());
        }
        match action {
            Action::Tool { tool } => {
                if self.tool.is_none() {
                    self.pending = None;
                }
                self.tool = (self.tool != Some(tool)).then_some(tool);
                if self.interacting.is_some() {
                    self.resume_delay(now);
                }
            }
            Action::Color { index } if index < SWATCHES.len() => self.color = index,
            Action::Begin => {
                if screen.is_none_or(|i| i >= self.displays.len()) || self.tool.is_none() {
                    return Err("Choose a drawing tool first.");
                }
                self.interacting = screen;
            }
            Action::Abort => self.resume_delay(now),
            Action::Drop => self.cancel(now),
            Action::Clear => {
                self.pending = None;
                self.waiting.clear();
                self.interacting = None;
                self.expire = None;
                self.ink.clear();
                self.redo.clear();
                self.steps.fill(1);
            }
            Action::ClearRegion => {
                self.region = None;
                self.pending = None;
                self.expire_later(now);
            }
            Action::Undo if !self.auto => {
                if let Some(item) = self.ink.pop() {
                    if item.1.tool == Tool::Step {
                        self.steps[item.0] = item.1.step;
                    }
                    self.redo.push(item);
                }
            }
            Action::Redo if !self.auto => {
                if let Some(item) = self.redo.pop() {
                    if item.1.tool == Tool::Step {
                        self.steps[item.0] = item.1.step + 1;
                    }
                    self.ink.push(item);
                }
            }
            Action::Capture => self.manual(screen, false, now),
            Action::Draw {
                tool,
                mut points,
                text,
                pinned,
            } => {
                let armed = self.tool;
                self.resume_delay(now);
                let i = screen
                    .filter(|&i| i < self.displays.len())
                    .ok_or("Choose a display.")?;
                if Some(tool) != armed
                    || points.is_empty()
                    || points.len() > 100_000
                    || text.len() > 2048
                {
                    return Err("The drawing is no longer valid.");
                }
                let d = &self.displays[i];
                for p in &mut points {
                    if !p.x.is_finite() || !p.y.is_finite() {
                        return Err("Invalid point.");
                    }
                    p.x = p.x.clamp(0., f64::from(d.bounds.width) / d.scale);
                    p.y = p.y.clamp(0., f64::from(d.bounds.height) / d.scale);
                }
                let a = points[0];
                let b = points[points.len() - 1];
                if matches!(tool, Tool::Window | Tool::Region) {
                    let crop = if tool == Tool::Window {
                        let point = Point::new((a.x * d.scale) as i32, (a.y * d.scale) as i32);
                        d.targets.iter().find(|r| r.contains(point)).copied()
                    } else {
                        d.crop(a, b)
                    };
                    if let Some(r) = crop {
                        self.region = Some((i, r));
                        self.last_region = Some((i, r));
                        self.region_is_window = tool == Tool::Window;
                        self.cancel(now);
                    }
                    return Ok(());
                }
                if (tool == Tool::Text && text.trim().is_empty())
                    || (!matches!(tool, Tool::Step | Tool::Text | Tool::Pen | Tool::Highlight)
                        && points.len() < 2)
                {
                    return Ok(());
                }
                let mark = Mark {
                    redact_style: self.prefs.snap_redact_style,
                    tool,
                    points,
                    color: self.color,
                    text,
                    fill: self.prefs.snap_box_infill,
                    step: self.steps[i],
                    pinned: pinned || self.prefs.walkthrough_keep_marks,
                };
                if tool == Tool::Step {
                    self.steps[i] += 1;
                }
                self.ink.push((i, mark));
                self.redo.clear();
                if self.auto {
                    if let Some(p) = self.pending
                        && p.trigger == Trigger::Drawing
                        && p.screen != i
                    {
                        self.waiting.retain(|screen| *screen != i);
                        self.waiting.push(i);
                        self.pending = Some(Pending { at: now, ..p });
                    } else {
                        self.pending = Some(Pending {
                            screen: i,
                            trigger: Trigger::Drawing,
                            at: now + self.delay(Trigger::Drawing),
                        });
                    }
                }
            }
            _ => return Err("Unavailable drawing control."),
        }
        Ok(())
    }

    pub fn manual_deadline(&self) -> Option<u64> {
        self.pending
            .filter(|p| matches!(p.trigger, Trigger::Manual | Trigger::Whole))
            .map(|p| p.at)
    }

    pub fn deadline(&self) -> Option<u64> {
        if self.busy || self.interacting.is_some() {
            return None;
        }
        self.pending.map(|p| p.at).or(self.expire)
    }

    pub fn due(&mut self, now: u64) -> Option<Shot> {
        if self.deadline().is_none_or(|t| now < t) {
            return None;
        }
        let Some(p) = self.pending.take() else {
            self.ink.retain(|(_, m)| m.pinned);
            self.expire = None;
            self.reset_empty_steps();
            return None;
        };
        self.busy = true;
        let display = &self.displays[p.screen];
        let mut bounds = display.bounds;
        if let Some((i, r)) = self.region
            && i == p.screen
            && p.trigger != Trigger::Whole
        {
            bounds = Rect::new(bounds.x + r.x, bounds.y + r.y, r.width, r.height);
        }
        let marks = self
            .ink
            .iter()
            .filter(|(i, m)| *i == p.screen && (p.trigger != Trigger::Click || m.pinned))
            .map(|(_, m)| m.vector())
            .collect();
        Some(Shot {
            screen: p.screen,
            display: display.bounds,
            display_name: display.name.clone(),
            bounds,
            scale: display.scale,
            marks,
        })
    }

    pub fn complete(&mut self, screen: usize, success: bool, now: u64) {
        self.busy = false;
        if success {
            self.ink.retain(|(i, m)| *i != screen || m.pinned);
            self.redo.clear();
            self.reset_empty_steps();
            if self.auto && self.waiting.is_empty() {
                self.tool = None;
            }
        }
        self.expire_later(now);
        if let Some(screen) = self.waiting.pop() {
            self.pending = Some(Pending {
                screen,
                trigger: Trigger::Drawing,
                at: now + self.delay(Trigger::Drawing),
            });
        }
    }

    pub fn flush(&mut self, now: u64) {
        if let Some(p) = self.pending.as_mut()
            && p.trigger != Trigger::Manual
        {
            self.interacting = None;
            p.at = now;
        }
    }

    fn reset_empty_steps(&mut self) {
        for i in 0..self.steps.len() {
            if !self.has_ink(i) {
                self.steps[i] = 1;
            }
        }
    }
}
