//! Pure-Rust Snap geometry math, pointed-window hit-testing, annotation vector objects,
//! undo/redo history, and RGBA/PNG raster compositing.
//!
//! Live OS screen capture is intentionally kept out of this crate and injected via
//! `WalkthroughSnapPort`.

use std::fs::File;
use std::io::{BufReader, BufWriter, Cursor};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Result, WalkthroughError};

// ---------------------------------------------------------------------------
// Geometry Constants & Primitives
// ---------------------------------------------------------------------------

/// Space between a selection frame and the floating Snap toolbar (logical px).
pub const TOOLBAR_GAP: i32 = 10;
/// Minimum margin between floating Snap chrome and a screen edge (logical px).
pub const EDGE_MARGIN: i32 = 8;
/// How far outside a selection edge the pointer still grabs it (logical px).
pub const GRAB_OUTSIDE: i32 = 10;
/// How far inside a selection edge the pointer grabs it (logical px).
pub const GRAB_INSIDE: i32 = 4;
/// Along an edge, distance from an endpoint that activates corner resizing (logical px).
pub const GRAB_CORNER: i32 = 16;
/// Magnetic snapping distance to window edges (logical px).
pub const SNAP_DISTANCE: i32 = 10;
/// Minimum selection width/height (logical px).
pub const MIN_SELECTION: i32 = 6;
/// Minimum window dimension considered as an edge-snapping target (logical px).
pub const MIN_WINDOW_TARGET: i32 = 24;

// Annotation visual constants matching OpenWhisper `ui_qt/snap/annotations.py`.
pub const MIN_DRAG: f64 = 6.0;
pub const ARROW_WIDTH: f64 = 4.0;
pub const BOX_WIDTH: f64 = 3.0;
pub const PEN_WIDTH: f64 = 4.0;
pub const HIGHLIGHTER_WIDTH: f64 = 18.0;
pub const HIGHLIGHTER_ALPHA: u8 = 120;
pub const BOX_FILL_ALPHA: u8 = 24;
pub const BOX_RADIUS: f64 = 6.0;
pub const STEP_RADIUS: f64 = 13.0;
pub const STEP_RING: f64 = 2.0;
pub const LABEL_PAD_X: f64 = 8.0;
pub const LABEL_PAD_Y: f64 = 3.0;
pub const LABEL_RADIUS: f64 = 6.0;
pub const ARROW_BEND: f64 = 0.1;
pub const ARROW_MAX_BEND: f64 = 26.0;
pub const BLUR_BLOCK_SIZE: u32 = 10;

/// Integer 2D point in logical or device pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    #[must_use]
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// Floating-point 2D point in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct PointF {
    pub x: f64,
    pub y: f64,
}

impl PointF {
    #[must_use]
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    #[must_use]
    pub fn distance_to(self, other: Self) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

/// Integer 2D size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

impl Size {
    #[must_use]
    pub const fn new(width: i32, height: i32) -> Self {
        Self { width, height }
    }
}

/// Half-open integer rectangle `[x, x + width) × [y, y + height)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    #[must_use]
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    #[must_use]
    pub const fn left(self) -> i32 {
        self.x
    }

    #[must_use]
    pub const fn top(self) -> i32 {
        self.y
    }

    /// Exclusive right edge (`x + width`).
    #[must_use]
    pub const fn right(self) -> i32 {
        self.x + self.width
    }

    /// Exclusive bottom edge (`y + height`).
    #[must_use]
    pub const fn bottom(self) -> i32 {
        self.y + self.height
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    #[must_use]
    pub const fn contains(self, point: Point) -> bool {
        !self.is_empty()
            && point.x >= self.x
            && point.x < self.right()
            && point.y >= self.y
            && point.y < self.bottom()
    }

    /// Intersection of two rectangles; returns an empty rectangle if disjoint.
    #[must_use]
    pub fn intersect(self, other: Self) -> Self {
        if self.is_empty() || other.is_empty() {
            return Self::default();
        }
        let left = self.left().max(other.left());
        let top = self.top().max(other.top());
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= left || bottom <= top {
            Self::default()
        } else {
            Self::new(left, top, right - left, bottom - top)
        }
    }

    /// Bounding union of two rectangles.
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let left = self.left().min(other.left());
        let top = self.top().min(other.top());
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Self::new(left, top, right - left, bottom - top)
    }

    /// Translate rectangle by `(dx, dy)`.
    #[must_use]
    pub const fn translate(self, dx: i32, dy: i32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.width, self.height)
    }
}

/// Floating-point bounding rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct RectF {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl RectF {
    #[must_use]
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    #[must_use]
    pub fn from_points(a: PointF, b: PointF) -> Self {
        let left = a.x.min(b.x);
        let top = a.y.min(b.y);
        let right = a.x.max(b.x);
        let bottom = a.y.max(b.y);
        Self::new(left, top, right - left, bottom - top)
    }

    #[must_use]
    pub fn right(self) -> f64 {
        self.x + self.width
    }

    #[must_use]
    pub fn bottom(self) -> f64 {
        self.y + self.height
    }

    #[must_use]
    pub fn expand(self, margin: f64) -> Self {
        Self::new(
            self.x - margin,
            self.y - margin,
            self.width + 2.0 * margin,
            self.height + 2.0 * margin,
        )
    }
}

/// Display monitor descriptor in virtual desktop coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub id: String,
    pub name: String,
    /// Logical monitor bounds on the virtual desktop.
    pub bounds: Rect,
    /// Scale factor (e.g. `1.0`, `1.25`, `1.5`, `2.0`).
    pub device_pixel_ratio: f64,
    pub primary: bool,
}

/// Top-level window descriptor in virtual desktop coordinates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: u64,
    pub title: String,
    /// Logical window frame on the virtual desktop.
    pub frame: Rect,
    pub visible: bool,
    pub minimized: bool,
    pub cloaked: bool,
    /// True if this window belongs to OpenWhisper itself (excluded from hit-testing & snapping).
    pub is_own_window: bool,
}

/// Which selection edges a resize grab moves (`-1` low, `0` fixed, `+1` high).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Grab {
    pub x: i32,
    pub y: i32,
}

impl Grab {
    #[must_use]
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

// ---------------------------------------------------------------------------
// Multi-Monitor / Region Geometry & Hit-Testing
// ---------------------------------------------------------------------------

/// Rectangle covered by a drag from `a` to `b`: `|dx|` by `|dy|` pixels.
#[must_use]
pub fn span(a: Point, b: Point) -> Rect {
    Rect::new(
        a.x.min(b.x),
        a.y.min(b.y),
        (b.x - a.x).abs(),
        (b.y - a.y).abs(),
    )
}

/// Magnetize `point` to edges of `targets` within [`SNAP_DISTANCE`], favoring corners
/// when both axes are within range.
#[must_use]
pub fn snap_point(point: PointF, targets: &[Rect]) -> PointF {
    let mut best = point;
    let mut best_axes: i32 = 0;
    let mut best_neg_dist: f64 = 0.0;
    let snap = f64::from(SNAP_DISTANCE);

    for &rect in targets {
        if rect.is_empty() {
            continue;
        }
        let left = f64::from(rect.left());
        let top = f64::from(rect.top());
        let right = f64::from(rect.right());
        let bottom = f64::from(rect.bottom());
        if !(left - snap <= point.x
            && point.x <= right + snap
            && top - snap <= point.y
            && point.y <= bottom + snap)
        {
            continue;
        }
        let edge_x = if (left - point.x).abs() <= (right - point.x).abs() {
            left
        } else {
            right
        };
        let edge_y = if (top - point.y).abs() <= (bottom - point.y).abs() {
            top
        } else {
            bottom
        };
        let dx = (edge_x - point.x).abs();
        let dy = (edge_y - point.y).abs();
        let near_x = dx <= snap;
        let near_y = dy <= snap;
        let axes = i32::from(near_x) + i32::from(near_y);
        let neg_dist = -(if near_x { dx } else { 0.0 }) - (if near_y { dy } else { 0.0 });
        if axes > best_axes || (axes == best_axes && neg_dist > best_neg_dist) {
            best = PointF::new(
                if near_x { edge_x } else { point.x },
                if near_y { edge_y } else { point.y },
            );
            best_axes = axes;
            best_neg_dist = neg_dist;
        }
    }

    best
}

fn grab_side(value: i32, low: i32, high: i32, reach: i32) -> i32 {
    let near_low = low - GRAB_OUTSIDE <= value && value <= low + reach;
    let near_high = high - reach <= value && value <= high + GRAB_OUTSIDE;
    if near_low && near_high {
        if value - low < high - value { -1 } else { 1 }
    } else if near_low {
        -1
    } else if near_high {
        1
    } else {
        0
    }
}

/// Return the selection edge or corner under `point`, if any.
#[must_use]
pub fn grab_at(selection: Rect, point: Point) -> Option<Grab> {
    if selection.is_empty() {
        return None;
    }
    let left = selection.left();
    let top = selection.top();
    let right = selection.right();
    let bottom = selection.bottom();
    if !(left - GRAB_OUTSIDE <= point.x
        && point.x <= right + GRAB_OUTSIDE
        && top - GRAB_OUTSIDE <= point.y
        && point.y <= bottom + GRAB_OUTSIDE)
    {
        return None;
    }
    let mut gx = grab_side(point.x, left, right, GRAB_INSIDE);
    let mut gy = grab_side(point.y, top, bottom, GRAB_INSIDE);
    if gx != 0 && gy == 0 {
        gy = grab_side(point.y, top, bottom, GRAB_CORNER);
    } else if gy != 0 && gx == 0 {
        gx = grab_side(point.x, left, right, GRAB_CORNER);
    }
    if gx == 0 && gy == 0 {
        None
    } else {
        Some(Grab::new(gx, gy))
    }
}

/// Move the grabbed edges of `selection` to `point`, flipping cleanly across the opposite edge.
#[must_use]
pub fn resized(selection: Rect, grab: Grab, point: Point) -> Rect {
    let mut left = selection.left();
    let mut top = selection.top();
    let mut right = selection.right();
    let mut bottom = selection.bottom();
    if grab.x < 0 {
        left = point.x;
    } else if grab.x > 0 {
        right = point.x;
    }
    if grab.y < 0 {
        top = point.y;
    } else if grab.y > 0 {
        bottom = point.y;
    }
    span(Point::new(left, top), Point::new(right, bottom))
}

/// Convert logical `selection` to device pixels inside `image_rect`, rounding edges outward
/// so fractional DPI ratios (1.25, 1.5) never clip rows inside the frame.
#[must_use]
pub fn device_rect(selection: Rect, dpr: f64, image_rect: Rect) -> Rect {
    const EPSILON: f64 = 1e-6;
    let left = (f64::from(selection.left()) * dpr + EPSILON).floor() as i32;
    let top = (f64::from(selection.top()) * dpr + EPSILON).floor() as i32;
    let right = (f64::from(selection.right()) * dpr - EPSILON).ceil() as i32;
    let bottom = (f64::from(selection.bottom()) * dpr - EPSILON).ceil() as i32;
    Rect::new(left, top, right - left, bottom - top).intersect(image_rect)
}

fn clamp_low_wins(value: i32, low: i32, high: i32) -> i32 {
    low.max(value.min(high))
}

/// Position a floating toolbar centered under `selection`, flipping above when there is no room
/// below, or sitting inside the selection's bottom edge when the selection fills the screen.
#[must_use]
pub fn place_toolbar(size: Size, selection: Rect, bounds: Rect, gap: i32, margin: i32) -> Point {
    let x = clamp_low_wins(
        selection.x + (selection.width - size.width).div_euclid(2),
        bounds.left() + margin,
        bounds.right() - margin - size.width,
    );
    let floor = bounds.bottom() - margin - size.height;
    let below = selection.bottom() + gap;
    if below <= floor {
        return Point::new(x, below);
    }
    let above = selection.top() - gap - size.height;
    if above >= bounds.top() + margin {
        return Point::new(x, above);
    }
    let inside = selection.bottom() - gap - size.height;
    Point::new(x, clamp_low_wins(inside, bounds.top() + margin, floor))
}

/// Position the selection size badge just above the selection's top-left, else just inside.
#[must_use]
pub fn badge_rect(size: Size, selection: Rect, bounds: Rect, gap: i32) -> Rect {
    let mut y = selection.top() - gap - size.height;
    if y < bounds.top() + 4 {
        y = selection.top() + gap;
    }
    let x = clamp_low_wins(
        selection.left(),
        bounds.left() + 4,
        bounds.right() - 4 - size.width,
    );
    Rect::new(x, y, size.width, size.height)
}

fn round_half_even_i32(value: f64) -> i32 {
    let floor = value.floor();
    let frac = value - floor;
    let base = floor as i32;
    if frac > 0.5 || (frac == 0.5 && base.rem_euclid(2) != 0) {
        base + 1
    } else {
        base
    }
}

/// Convert a physical pixel window rectangle relative to a monitor's physical origin into logical pixels.
#[must_use]
pub fn logical_frame(
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    origin: Point,
    scale: f64,
) -> Rect {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    Rect::new(
        round_half_even_i32(f64::from(left - origin.x) / scale),
        round_half_even_i32(f64::from(top - origin.y) / scale),
        round_half_even_i32(f64::from(right - left) / scale),
        round_half_even_i32(f64::from(bottom - top) / scale),
    )
}

/// Locate the monitor containing `point`, falling back to the primary or first monitor.
#[must_use]
pub fn monitor_at(monitors: &[MonitorInfo], point: Point) -> Option<&MonitorInfo> {
    monitors
        .iter()
        .find(|m| m.bounds.contains(point))
        .or_else(|| monitors.iter().find(|m| m.primary))
        .or_else(|| monitors.first())
}

/// Bounding rectangle covering all provided monitors.
#[must_use]
pub fn virtual_bounds(monitors: &[MonitorInfo]) -> Rect {
    monitors
        .iter()
        .fold(Rect::default(), |acc, m| acc.union(m.bounds))
}

/// Find the topmost eligible window under `pointer`, clipped to the pointer's monitor bounds.
///
/// `windows_front_to_back` must be ordered front-to-back (topmost z-order first).
/// If `prefer_foreground_when_over_own` is true and the pointer lies over one of OpenWhisper's
/// own windows, the topmost non-own visible window on that monitor is selected instead.
#[must_use]
pub fn window_under_pointer(
    monitors: &[MonitorInfo],
    windows_front_to_back: &[WindowInfo],
    pointer: Point,
    prefer_foreground_when_over_own: bool,
) -> Option<Rect> {
    let monitor = monitor_at(monitors, pointer)?;
    let over_own = windows_front_to_back.iter().any(|w| {
        w.is_own_window && w.visible && !w.minimized && !w.cloaked && w.frame.contains(pointer)
    });

    let eligible = |w: &&WindowInfo| -> bool {
        !w.is_own_window && w.visible && !w.minimized && !w.cloaked && !w.frame.is_empty()
    };

    let found = if over_own && prefer_foreground_when_over_own {
        windows_front_to_back
            .iter()
            .filter(eligible)
            .find(|w| !w.frame.intersect(monitor.bounds).is_empty())
    } else {
        windows_front_to_back
            .iter()
            .filter(eligible)
            .find(|w| w.frame.contains(pointer))
    }?;

    let clipped = found.frame.intersect(monitor.bounds);
    if clipped.is_empty() {
        None
    } else {
        Some(clipped)
    }
}

/// Subtract `blocker` from a list of non-overlapping rectangles (for exact z-order occlusion).
fn subtract_rect(rects: &[Rect], blocker: Rect) -> Vec<Rect> {
    let mut out = Vec::with_capacity(rects.len());
    for &r in rects {
        let inter = r.intersect(blocker);
        if inter.is_empty() {
            out.push(r);
            continue;
        }
        // Top strip
        if inter.top() > r.top() {
            out.push(Rect::new(r.left(), r.top(), r.width, inter.top() - r.top()));
        }
        // Bottom strip
        if inter.bottom() < r.bottom() {
            out.push(Rect::new(
                r.left(),
                inter.bottom(),
                r.width,
                r.bottom() - inter.bottom(),
            ));
        }
        // Left strip
        if inter.left() > r.left() {
            out.push(Rect::new(
                r.left(),
                inter.top(),
                inter.left() - r.left(),
                inter.height,
            ));
        }
        // Right strip
        if inter.right() < r.right() {
            out.push(Rect::new(
                inter.right(),
                inter.top(),
                r.right() - inter.right(),
                inter.height,
            ));
        }
    }
    out
}

/// Return visible, unoccluded window rectangles on `screen_bounds` suitable for edge snapping.
///
/// Matches `pointed.cpp::windowTargets`: skips own, invisible, minimized, cloaked, and tiny
/// (`< 24 px`) windows; preserves actual straddling frame edges while dropping windows fully
/// covered by higher z-order windows.
#[must_use]
pub fn window_targets(screen_bounds: Rect, windows_front_to_back: &[WindowInfo]) -> Vec<Rect> {
    let mut visible = Vec::new();
    let mut covered: Vec<Rect> = Vec::new();

    for window in windows_front_to_back {
        if window.is_own_window
            || !window.visible
            || window.minimized
            || window.cloaked
            || window.frame.width < MIN_WINDOW_TARGET
            || window.frame.height < MIN_WINDOW_TARGET
        {
            continue;
        }
        let on_screen = window.frame.intersect(screen_bounds);
        if on_screen.is_empty() {
            continue;
        }
        let mut uncovered = vec![on_screen];
        for &c in &covered {
            uncovered = subtract_rect(&uncovered, c);
            if uncovered.is_empty() {
                break;
            }
        }
        if !uncovered.is_empty() {
            visible.push(window.frame);
            covered.push(on_screen);
        }
    }

    visible
}

// ---------------------------------------------------------------------------
// Colors, Swatches & Annotations
// ---------------------------------------------------------------------------

/// RGBA8 color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    #[must_use]
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    #[must_use]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    #[must_use]
    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    /// Parse `#RRGGBB` or `#RRGGBBAA` (case-insensitive).
    #[must_use]
    pub fn from_hex(hex: &str) -> Option<Self> {
        let s = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
        match s.len() {
            6 => {
                let r = u8::from_str_radix(&s[0..2], 16).ok()?;
                let g = u8::from_str_radix(&s[2..4], 16).ok()?;
                let b = u8::from_str_radix(&s[4..6], 16).ok()?;
                Some(Self::rgb(r, g, b))
            }
            8 => {
                let r = u8::from_str_radix(&s[0..2], 16).ok()?;
                let g = u8::from_str_radix(&s[2..4], 16).ok()?;
                let b = u8::from_str_radix(&s[4..6], 16).ok()?;
                let a = u8::from_str_radix(&s[6..8], 16).ok()?;
                Some(Self::rgba(r, g, b, a))
            }
            _ => None,
        }
    }

    /// Format as uppercase `#RRGGBB`.
    #[must_use]
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }
}

/// Named color swatch in the Snap toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Swatch {
    pub name: &'static str,
    pub color: Color,
}

/// Default Snap swatches: Coral, Amber, Blue, Green.
pub const SWATCHES: [Swatch; 4] = [
    Swatch {
        name: "Coral",
        color: Color::rgb(0xFF, 0x4F, 0x3A),
    },
    Swatch {
        name: "Amber",
        color: Color::rgb(0xF5, 0xA5, 0x24),
    },
    Swatch {
        name: "Blue",
        color: Color::rgb(0x3A, 0x7B, 0xFD),
    },
    Swatch {
        name: "Green",
        color: Color::rgb(0x1F, 0xA4, 0x63),
    },
];

/// Opaque redaction cover color (`#181A20`).
pub const REDACTION_COLOR: Color = Color::rgb(0x18, 0x1A, 0x20);
use ow_core::settings::SnapRedactStyle;
#[path = "redaction.rs"]
mod redaction;

/// High-contrast text color for badges/labels filled with `color`.
///
/// White on dark/mid tones (Coral, Blue, Green); `#2A1A06` on light fills (relative luminance >= 0.3, e.g. Amber).
#[must_use]
pub fn ink_for(color: Color) -> Color {
    let channel = |c: u8| -> f64 {
        let s = f64::from(c) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    let luminance =
        0.2126 * channel(color.r) + 0.7152 * channel(color.g) + 0.0722 * channel(color.b);
    if luminance >= 0.3 {
        Color::rgb(0x2A, 0x1A, 0x06)
    } else {
        Color::rgb(0xFF, 0xFF, 0xFF)
    }
}

/// Active drawing tool in Snap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapTool {
    Arrow,
    Box,
    Ellipse,
    StepNumber,
    TextLabel,
    FreehandPen,
    Highlight,
    Blur,
    Redact,
}

/// A vector annotation mark drawn on a Snap screenshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Annotation {
    Arrow {
        start: PointF,
        end: PointF,
        color: Color,
        width: f64,
    },
    Box {
        start: PointF,
        end: PointF,
        color: Color,
        width: f64,
        infill: bool,
    },
    Ellipse {
        start: PointF,
        end: PointF,
        color: Color,
        width: f64,
        infill: bool,
    },
    StepNumber {
        center: PointF,
        number: u32,
        color: Color,
    },
    TextLabel {
        pos: PointF,
        text: String,
        color: Color,
        font_size: f64,
    },
    FreehandPen {
        points: Vec<PointF>,
        color: Color,
        width: f64,
    },
    Highlight {
        points: Vec<PointF>,
        color: Color,
        width: f64,
    },
    Blur {
        start: PointF,
        end: PointF,
        block_size: u32,
    },
    Redact {
        style: SnapRedactStyle,
        start: PointF,
        end: PointF,
    },
}

impl Annotation {
    #[must_use]
    pub fn arrow(start: PointF, end: PointF, color: Color) -> Self {
        Self::Arrow {
            start,
            end,
            color,
            width: ARROW_WIDTH,
        }
    }

    #[must_use]
    pub fn rect_box(start: PointF, end: PointF, color: Color, infill: bool) -> Self {
        Self::Box {
            start,
            end,
            color,
            width: BOX_WIDTH,
            infill,
        }
    }

    #[must_use]
    pub fn ellipse(start: PointF, end: PointF, color: Color, infill: bool) -> Self {
        Self::Ellipse {
            start,
            end,
            color,
            width: BOX_WIDTH,
            infill,
        }
    }

    #[must_use]
    pub fn step_number(center: PointF, number: u32, color: Color) -> Self {
        Self::StepNumber {
            center,
            number,
            color,
        }
    }

    #[must_use]
    pub fn text_label(pos: PointF, text: impl Into<String>, color: Color) -> Self {
        Self::TextLabel {
            pos,
            text: text.into(),
            color,
            font_size: 16.0,
        }
    }

    #[must_use]
    pub fn freehand_pen(points: Vec<PointF>, color: Color) -> Self {
        Self::FreehandPen {
            points,
            color,
            width: PEN_WIDTH,
        }
    }

    #[must_use]
    pub fn highlight(points: Vec<PointF>, color: Color) -> Self {
        Self::Highlight {
            points,
            color,
            width: HIGHLIGHTER_WIDTH,
        }
    }

    #[must_use]
    pub fn blur(start: PointF, end: PointF) -> Self {
        Self::Blur {
            start,
            end,
            block_size: BLUR_BLOCK_SIZE,
        }
    }

    #[must_use]
    pub fn redact(start: PointF, end: PointF) -> Self {
        Self::Redact {
            start,
            end,
            style: SnapRedactStyle::Blackout,
        }
    }
}

/// Start a drag-created draft annotation at `point`; returns `None` for click-placed tools
/// (`TextLabel`, `StepNumber`).
#[must_use]
pub fn new_draft(
    tool: SnapTool,
    point: PointF,
    color: Color,
    box_infill: bool,
) -> Option<Annotation> {
    match tool {
        SnapTool::Arrow => Some(Annotation::arrow(point, point, color)),
        SnapTool::Box => Some(Annotation::rect_box(point, point, color, box_infill)),
        SnapTool::Ellipse => Some(Annotation::ellipse(point, point, color, box_infill)),
        SnapTool::FreehandPen => Some(Annotation::freehand_pen(vec![point], color)),
        SnapTool::Highlight => Some(Annotation::highlight(vec![point], color)),
        SnapTool::Blur => Some(Annotation::blur(point, point)),
        SnapTool::Redact => Some(Annotation::redact(point, point)),
        SnapTool::TextLabel | SnapTool::StepNumber => None,
    }
}

fn clamp_point_to_bounds(point: PointF, bounds: Option<RectF>) -> PointF {
    match bounds {
        Some(b) => PointF::new(
            point.x.clamp(b.x, b.right()),
            point.y.clamp(b.y, b.bottom()),
        ),
        None => point,
    }
}

fn constrain_square(start: PointF, target: PointF, bounds: Option<RectF>) -> PointF {
    let dx = target.x - start.x;
    let dy = target.y - start.y;
    let mut side = dx.abs().max(dy.abs());
    let sx = if dx < 0.0 { -1.0 } else { 1.0 };
    let sy = if dy < 0.0 { -1.0 } else { 1.0 };
    if let Some(b) = bounds {
        let max_x = if sx < 0.0 {
            start.x - b.x
        } else {
            b.right() - start.x
        };
        let max_y = if sy < 0.0 {
            start.y - b.y
        } else {
            b.bottom() - start.y
        };
        side = side.min(max_x.max(0.0)).min(max_y.max(0.0));
    }
    PointF::new(start.x + sx * side, start.y + sy * side)
}

fn constrain_angle_45(start: PointF, target: PointF, bounds: Option<RectF>) -> PointF {
    let dx = target.x - start.x;
    let dy = target.y - start.y;
    let len = dx.hypot(dy);
    if len <= 1e-6 {
        return start;
    }
    let step = std::f64::consts::FRAC_PI_4;
    let angle = (dy.atan2(dx) / step).round() * step;
    let raw = PointF::new(start.x + len * angle.cos(), start.y + len * angle.sin());
    clamp_point_to_bounds(raw, bounds)
}

/// Extend an in-progress draft annotation to `point`.
///
/// With `constrained = true` (Shift held):
/// - `Arrow` snaps to 45° bearings.
/// - `Box`, `Ellipse`, `Blur`, `Redact` constrain to squares/circles.
/// - `FreehandPen` and `Highlight` filter sub-1.5 px jitter.
pub fn extend_draft(
    draft: &mut Annotation,
    point: PointF,
    constrained: bool,
    bounds: Option<RectF>,
) {
    let clamped = clamp_point_to_bounds(point, bounds);
    match draft {
        Annotation::Arrow { start, end, .. } => {
            *end = if constrained {
                constrain_angle_45(*start, clamped, bounds)
            } else {
                clamped
            };
        }
        Annotation::Box { start, end, .. }
        | Annotation::Ellipse { start, end, .. }
        | Annotation::Blur { start, end, .. }
        | Annotation::Redact { start, end, .. } => {
            *end = if constrained {
                constrain_square(*start, clamped, bounds)
            } else {
                clamped
            };
        }
        Annotation::FreehandPen { points, .. } | Annotation::Highlight { points, .. } => {
            if let Some(&last) = points.last() {
                if last.distance_to(clamped) >= 1.5 {
                    points.push(clamped);
                }
            } else {
                points.push(clamped);
            }
        }
        Annotation::StepNumber { .. } | Annotation::TextLabel { .. } => {}
    }
}

/// Whether a finished annotation is large/non-empty enough to keep.
#[must_use]
pub fn meaningful(item: &Annotation) -> bool {
    match item {
        Annotation::Arrow { start, end, .. } => start.distance_to(*end) >= MIN_DRAG,
        Annotation::Box { start, end, .. } | Annotation::Ellipse { start, end, .. } => {
            let w = (end.x - start.x).abs();
            let h = (end.y - start.y).abs();
            w >= 3.0 && h >= 3.0 && w.hypot(h) >= MIN_DRAG
        }
        Annotation::Blur { start, end, .. } | Annotation::Redact { start, end, .. } => {
            (end.x - start.x).abs() >= 3.0 && (end.y - start.y).abs() >= 3.0
        }
        Annotation::FreehandPen { points, .. } | Annotation::Highlight { points, .. } => {
            !points.is_empty()
        }
        Annotation::TextLabel { text, .. } => !text.trim().is_empty(),
        Annotation::StepNumber { .. } => true,
    }
}

/// Approximate label tag rectangle for a [`Annotation::TextLabel`].
#[must_use]
pub fn label_rect(pos: PointF, text: &str, font_size: f64) -> RectF {
    let char_w = (font_size * 0.62).max(6.0);
    let char_h = font_size.max(10.0);
    let lines: Vec<&str> = text.split('\n').collect();
    let max_cols = lines
        .iter()
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(1)
        .max(1);
    let w = max_cols as f64 * char_w + 2.0 * LABEL_PAD_X;
    let h = lines.len().max(1) as f64 * (char_h * 1.2) + 2.0 * LABEL_PAD_Y;
    RectF::new(pos.x, pos.y, w, h)
}

/// Bounding rectangle covering every pixel an annotation paints.
#[must_use]
pub fn annotation_bounds(item: &Annotation) -> RectF {
    match item {
        Annotation::Arrow {
            start, end, width, ..
        } => {
            let len = start.distance_to(*end);
            let pad = (width * 3.5).max(ARROW_MAX_BEND.min(len * ARROW_BEND) + width * 2.0);
            RectF::from_points(*start, *end).expand(pad)
        }
        Annotation::Box {
            start, end, width, ..
        }
        | Annotation::Ellipse {
            start, end, width, ..
        } => RectF::from_points(*start, *end).expand(*width),
        Annotation::Blur { start, end, .. } => RectF::from_points(*start, *end),
        Annotation::Redact { start, end, .. } => redaction::bounds(*start, *end),
        Annotation::StepNumber { center, .. } => {
            let r = STEP_RADIUS + STEP_RING + 2.0;
            RectF::new(center.x - r, center.y - r, 2.0 * r, 2.0 * r)
        }
        Annotation::TextLabel {
            pos,
            text,
            font_size,
            ..
        } => label_rect(*pos, text, *font_size).expand(2.0),
        Annotation::FreehandPen { points, width, .. }
        | Annotation::Highlight { points, width, .. } => {
            let Some(&first) = points.first() else {
                return RectF::default();
            };
            let (mut min_x, mut min_y, mut max_x, mut max_y) = (first.x, first.y, first.x, first.y);
            for p in points.iter().skip(1) {
                min_x = min_x.min(p.x);
                min_y = min_y.min(p.y);
                max_x = max_x.max(p.x);
                max_y = max_y.max(p.y);
            }
            RectF::new(min_x, min_y, max_x - min_x, max_y - min_y).expand(*width)
        }
    }
}

/// Undo/redo stack for annotations on a single Snap screenshot.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AnnotationStack {
    items: Vec<Annotation>,
    undone: Vec<Annotation>,
}

impl AnnotationStack {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn items(&self) -> &[Annotation] {
        &self.items
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    #[must_use]
    pub fn can_undo(&self) -> bool {
        !self.items.is_empty()
    }

    #[must_use]
    pub fn can_redo(&self) -> bool {
        !self.undone.is_empty()
    }

    /// Push a new annotation and clear the redo history.
    pub fn add(&mut self, item: Annotation) {
        self.items.push(item);
        self.undone.clear();
    }

    /// Undo the latest annotation, moving it onto the redo stack.
    pub fn undo(&mut self) -> Option<Annotation> {
        let item = self.items.pop()?;
        self.undone.push(item.clone());
        Some(item)
    }

    /// Redo the most recently undone annotation.
    pub fn redo(&mut self) -> Option<Annotation> {
        let item = self.undone.pop()?;
        self.items.push(item.clone());
        Some(item)
    }

    /// Remove all annotations and clear redo history.
    pub fn clear(&mut self) {
        self.items.clear();
        self.undone.clear();
    }

    /// Next step badge number (1-based). Undoing a step returns its number.
    #[must_use]
    pub fn next_step_number(&self) -> u32 {
        self.items
            .iter()
            .filter_map(|a| match a {
                Annotation::StepNumber { number, .. } => Some(*number),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            + 1
    }
}

// ---------------------------------------------------------------------------
// Pure-Rust RGBA8 Image & PNG Codec
// ---------------------------------------------------------------------------

/// Row-major RGBA8 bitmap buffer (`width * height * 4` bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    /// Allocate a solid-filled RGBA8 image.
    #[must_use]
    pub fn new_solid(width: u32, height: u32, color: Color) -> Self {
        let count = (width as usize).saturating_mul(height as usize);
        let mut pixels = Vec::with_capacity(count * 4);
        for _ in 0..count {
            pixels.extend_from_slice(&[color.r, color.g, color.b, color.a]);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    /// Construct from raw RGBA8 bytes, validating buffer length.
    pub fn from_rgba(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| WalkthroughError::invalid_input("image dimensions overflow"))?;
        if pixels.len() != expected {
            return Err(WalkthroughError::invalid_input(format!(
                "expected {expected} RGBA bytes, got {}",
                pixels.len()
            )));
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// Read pixel at `(x, y)` if in bounds.
    #[must_use]
    pub fn get_pixel(&self, x: u32, y: u32) -> Option<Color> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        Some(Color::rgba(
            self.pixels[idx],
            self.pixels[idx + 1],
            self.pixels[idx + 2],
            self.pixels[idx + 3],
        ))
    }

    /// Overwrite pixel at `(x, y)` if in bounds.
    pub fn set_pixel(&mut self, x: i32, y: i32, color: Color) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        self.pixels[idx] = color.r;
        self.pixels[idx + 1] = color.g;
        self.pixels[idx + 2] = color.b;
        self.pixels[idx + 3] = color.a;
    }

    /// Porter-Duff source-over alpha blend of `src` onto pixel `(x, y)`.
    pub fn blend_pixel(&mut self, x: i32, y: i32, src: Color) {
        if src.a == 0 || x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        if src.a == 255 {
            self.set_pixel(x, y, src);
            return;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        let sa = f64::from(src.a) / 255.0;
        let da = f64::from(self.pixels[idx + 3]) / 255.0;
        let out_a = sa + da * (1.0 - sa);
        if out_a <= 0.0 {
            return;
        }
        let blend = |sc: u8, dc: u8| -> u8 {
            let v = (f64::from(sc) * sa + f64::from(dc) * da * (1.0 - sa)) / out_a;
            v.round().clamp(0.0, 255.0) as u8
        };
        self.pixels[idx] = blend(src.r, self.pixels[idx]);
        self.pixels[idx + 1] = blend(src.g, self.pixels[idx + 1]);
        self.pixels[idx + 2] = blend(src.b, self.pixels[idx + 2]);
        self.pixels[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    }

    /// Crop to `rect` (clamped to image bounds).
    #[must_use]
    pub fn crop(&self, rect: Rect) -> Self {
        let bounds = Rect::new(0, 0, self.width as i32, self.height as i32);
        let clipped = rect.intersect(bounds);
        if clipped.is_empty() {
            return Self {
                width: 0,
                height: 0,
                pixels: Vec::new(),
            };
        }
        let w = clipped.width as u32;
        let h = clipped.height as u32;
        let mut pixels = Vec::with_capacity((w as usize) * (h as usize) * 4);
        for row in clipped.top()..clipped.bottom() {
            let src_start =
                ((row as usize) * (self.width as usize) + (clipped.left() as usize)) * 4;
            let src_end = src_start + (w as usize) * 4;
            pixels.extend_from_slice(&self.pixels[src_start..src_end]);
        }
        Self {
            width: w,
            height: h,
            pixels,
        }
    }

    /// The widest live card is 270 logical pixels. Sample four points per
    /// output pixel at 2x display resolution, bounding work even for 4K input.
    /// Return None when the existing PNG is already small enough.
    pub fn walkthrough_thumbnail(&self) -> Result<Option<Vec<u8>>> {
        self.thumbnail_png(540)
    }

    /// A low-resolution backdrop for preview only. The saved screenshot
    /// is always captured and composited at the original resolution.
    pub fn redaction_preview_png(&self) -> Result<Vec<u8>> {
        match self.thumbnail_png(960)? {
            Some(png) => Ok(png),
            None => self.to_png_bytes(),
        }
    }

    fn thumbnail_png(&self, edge: u32) -> Result<Option<Vec<u8>>> {
        let longest = self.width.max(self.height);
        if longest <= edge || self.width == 0 || self.height == 0 {
            return Ok(None);
        }
        let size = |n: u32| {
            ((u64::from(n) * u64::from(edge) + u64::from(longest) / 2) / u64::from(longest)).max(1)
                as u32
        };
        let (width, height) = (size(self.width), size(self.height));
        let samples = |source: u32, dest: u32| {
            (0..dest)
                .map(|i| {
                    [1, 3].map(|quarter| {
                        (u64::from(i * 4 + quarter) * u64::from(source) / u64::from(dest * 4))
                            as usize
                    })
                })
                .collect::<Vec<_>>()
        };
        let xs = samples(self.width, width);
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for [top, bottom] in samples(self.height, height) {
            for &[left, right] in &xs {
                let offsets = [(top, left), (top, right), (bottom, left), (bottom, right)]
                    .map(|(y, x)| (y * self.width as usize + x) * 4);
                for channel in 0..4 {
                    let sum: u16 = offsets
                        .iter()
                        .map(|i| u16::from(self.pixels[i + channel]))
                        .sum();
                    pixels.push(((sum + 2) / 4) as u8);
                }
            }
        }
        Self::from_rgba(width, height, pixels)?
            .to_png_bytes()
            .map(Some)
    }

    /// Encode this image as lossless PNG bytes.
    pub fn to_png_bytes(&self) -> Result<Vec<u8>> {
        if self.width == 0 || self.height == 0 {
            return Err(WalkthroughError::invalid_input(
                "cannot encode empty image as PNG",
            ));
        }
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, self.width, self.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder
                .write_header()
                .map_err(|e| WalkthroughError::document_export(format!("PNG header error: {e}")))?;
            writer
                .write_image_data(&self.pixels)
                .map_err(|e| WalkthroughError::document_export(format!("PNG write error: {e}")))?;
        }
        Ok(out)
    }

    /// Decode PNG bytes into an RGBA8 image (converting RGB / grayscale / indexed PNGs automatically).
    pub fn from_png_bytes(bytes: &[u8]) -> Result<Self> {
        let mut decoder = png::Decoder::new(Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder
            .read_info()
            .map_err(|e| WalkthroughError::invalid_input(format!("invalid PNG: {e}")))?;
        let buf_size = reader
            .output_buffer_size()
            .ok_or_else(|| WalkthroughError::invalid_input("invalid PNG output buffer size"))?;
        let mut buf = vec![0u8; buf_size];
        let info = reader
            .next_frame(&mut buf)
            .map_err(|e| WalkthroughError::invalid_input(format!("corrupt PNG frame: {e}")))?;
        let raw = &buf[..info.buffer_size()];
        let pixel_count = (info.width as usize) * (info.height as usize);
        let mut pixels = Vec::with_capacity(pixel_count * 4);
        match info.color_type {
            png::ColorType::Rgba => pixels.extend_from_slice(raw),
            png::ColorType::Rgb => {
                for &[r, g, b] in raw.as_chunks::<3>().0 {
                    pixels.extend_from_slice(&[r, g, b, 255]);
                }
            }
            png::ColorType::GrayscaleAlpha => {
                for &[g, a] in raw.as_chunks::<2>().0 {
                    pixels.extend_from_slice(&[g, g, g, a]);
                }
            }
            png::ColorType::Grayscale => {
                for &g in raw {
                    pixels.extend_from_slice(&[g, g, g, 255]);
                }
            }
            other => {
                return Err(WalkthroughError::invalid_input(format!(
                    "unsupported PNG color type: {other:?}"
                )));
            }
        }
        Self::from_rgba(info.width, info.height, pixels)
    }

    /// Write this image as a PNG file, removing partial output if writing fails.
    pub fn save_png(&self, path: &Path) -> Result<()> {
        let bytes = self.to_png_bytes()?;
        let write_result = (|| -> std::io::Result<()> {
            let file = File::create(path)?;
            let mut writer = BufWriter::new(file);
            std::io::Write::write_all(&mut writer, &bytes)?;
            std::io::Write::flush(&mut writer)?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = std::fs::remove_file(path);
            return Err(err.into());
        }
        Ok(())
    }

    /// Load a PNG file from disk into an RGBA8 image.
    pub fn load_png(path: &Path) -> Result<Self> {
        let file = File::open(path)?;
        let mut reader = BufReader::new(file);
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut bytes)?;
        Self::from_png_bytes(&bytes)
    }
}

// ---------------------------------------------------------------------------
// Raster Annotation Compositor
// ---------------------------------------------------------------------------

/// Render all `annotations` onto a clone of `image`.
///
/// `origin` is subtracted from each annotation's logical coordinates and the result is multiplied
/// by `scale` (device-pixel ratio), clipping everything outside `image`.
#[must_use]
pub fn composite_annotations(
    image: &RgbaImage,
    annotations: &[Annotation],
    scale: f64,
    origin: PointF,
) -> RgbaImage {
    let mut canvas = image.clone();
    paint_annotations(&mut canvas, annotations, scale, origin);
    canvas
}

/// A live screenshot owns its pixels and can be annotated in place.
pub fn paint_annotations(
    canvas: &mut RgbaImage,
    annotations: &[Annotation],
    scale: f64,
    origin: PointF,
) {
    let s = if scale > 0.0 { scale } else { 1.0 };
    let map = |p: PointF| PointF::new((p.x - origin.x) * s, (p.y - origin.y) * s);

    for annotation in annotations {
        match annotation {
            Annotation::Arrow {
                start,
                end,
                color,
                width,
            } => {
                draw_arrow(
                    canvas,
                    map(*start),
                    map(*end),
                    *color,
                    (*width * s).max(1.0),
                    s,
                );
            }
            Annotation::Box {
                start,
                end,
                color,
                width,
                infill,
            } => {
                let r = RectF::from_points(map(*start), map(*end));
                draw_rounded_box(
                    canvas,
                    r,
                    *color,
                    (*width * s).max(1.0),
                    BOX_RADIUS * s,
                    *infill,
                );
            }
            Annotation::Ellipse {
                start,
                end,
                color,
                width,
                infill,
            } => {
                let r = RectF::from_points(map(*start), map(*end));
                draw_ellipse(canvas, r, *color, (*width * s).max(1.0), *infill);
            }
            Annotation::StepNumber {
                center,
                number,
                color,
            } => {
                draw_step_badge(canvas, map(*center), *number, *color, s);
            }
            Annotation::TextLabel {
                pos,
                text,
                color,
                font_size,
            } => {
                draw_text_label(canvas, map(*pos), text, *color, *font_size * s, s);
            }
            Annotation::FreehandPen {
                points,
                color,
                width,
            } => {
                let mapped: Vec<PointF> = points.iter().copied().map(map).collect();
                draw_polyline(canvas, &mapped, *color, (*width * s).max(1.0), false);
            }
            Annotation::Highlight {
                points,
                color,
                width,
            } => {
                let mapped: Vec<PointF> = points.iter().copied().map(map).collect();
                draw_polyline(
                    canvas,
                    &mapped,
                    color.with_alpha(HIGHLIGHTER_ALPHA),
                    (*width * s).max(2.0),
                    true,
                );
            }
            Annotation::Blur {
                start,
                end,
                block_size,
            } => {
                let r = RectF::from_points(map(*start), map(*end));
                apply_pixelate_blur(
                    canvas,
                    r,
                    ((*block_size as f64) * s).round().max(2.0) as u32,
                );
            }
            Annotation::Redact { start, end, style } => {
                let bounds = redaction::bounds(*start, *end);
                let region = RectF::from_points(
                    map(PointF::new(bounds.x, bounds.y)),
                    map(PointF::new(bounds.right(), bounds.bottom())),
                );
                redaction::paint(canvas, region, s, *style);
            }
        }
    }
}

/// Crop `image` to `device_rect(selection, dpr, image_rect)` and composite `annotations` onto the crop.
#[must_use]
pub fn crop_and_composite(
    image: &RgbaImage,
    selection: Rect,
    dpr: f64,
    annotations: &[Annotation],
) -> RgbaImage {
    let image_rect = Rect::new(0, 0, image.width as i32, image.height as i32);
    let dev = device_rect(selection, dpr, image_rect);
    let cropped = image.crop(dev);
    let s = if dpr > 0.0 { dpr } else { 1.0 };
    let origin = PointF::new(f64::from(dev.left()) / s, f64::from(dev.top()) / s);
    composite_annotations(&cropped, annotations, s, origin)
}

// --- Low-level pure-Rust raster primitives ---

fn fill_rect_solid(canvas: &mut RgbaImage, rect: RectF, color: Color) {
    let x0 = (rect.x.floor() as i32).max(0);
    let y0 = (rect.y.floor() as i32).max(0);
    let x1 = (rect.right().ceil() as i32).min(canvas.width as i32);
    let y1 = (rect.bottom().ceil() as i32).min(canvas.height as i32);
    for y in y0..y1 {
        for x in x0..x1 {
            canvas.blend_pixel(x, y, color);
        }
    }
}

fn apply_pixelate_blur(canvas: &mut RgbaImage, rect: RectF, block_size: u32) {
    let x0 = (rect.x.floor() as i32).max(0);
    let y0 = (rect.y.floor() as i32).max(0);
    let x1 = (rect.right().ceil() as i32).min(canvas.width as i32);
    let y1 = (rect.bottom().ceil() as i32).min(canvas.height as i32);
    let bs = (block_size as i32).max(2);

    let mut by = y0;
    while by < y1 {
        let by_end = (by + bs).min(y1);
        let mut bx = x0;
        while bx < x1 {
            let bx_end = (bx + bs).min(x1);
            let mut sum_r = 0u64;
            let mut sum_g = 0u64;
            let mut sum_b = 0u64;
            let mut sum_a = 0u64;
            let mut count = 0u64;
            for y in by..by_end {
                for x in bx..bx_end {
                    if let Some(p) = canvas.get_pixel(x as u32, y as u32) {
                        sum_r += u64::from(p.r);
                        sum_g += u64::from(p.g);
                        sum_b += u64::from(p.b);
                        sum_a += u64::from(p.a);
                        count += 1;
                    }
                }
            }
            if let Some(avg_r) = sum_r.checked_div(count) {
                let avg = Color::rgba(
                    avg_r as u8,
                    sum_g.checked_div(count).unwrap_or(0) as u8,
                    sum_b.checked_div(count).unwrap_or(0) as u8,
                    sum_a.checked_div(count).unwrap_or(255) as u8,
                );
                for y in by..by_end {
                    for x in bx..bx_end {
                        canvas.set_pixel(x, y, avg);
                    }
                }
            }
            bx += bs;
        }
        by += bs;
    }
}

fn draw_filled_circle(canvas: &mut RgbaImage, center: PointF, radius: f64, color: Color) {
    let x0 = ((center.x - radius - 1.0).floor() as i32).max(0);
    let y0 = ((center.y - radius - 1.0).floor() as i32).max(0);
    let x1 = ((center.x + radius + 1.0).ceil() as i32).min(canvas.width as i32);
    let y1 = ((center.y + radius + 1.0).ceil() as i32).min(canvas.height as i32);
    for y in y0..y1 {
        for x in x0..x1 {
            let dist = (f64::from(x) + 0.5 - center.x).hypot(f64::from(y) + 0.5 - center.y);
            let cov = (radius + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                let a = (f64::from(color.a) * cov).round().clamp(0.0, 255.0) as u8;
                canvas.blend_pixel(x, y, color.with_alpha(a));
            }
        }
    }
}

fn draw_circle_ring(
    canvas: &mut RgbaImage,
    center: PointF,
    radius: f64,
    thickness: f64,
    color: Color,
) {
    let half = thickness * 0.5;
    let outer = radius + half;
    let x0 = ((center.x - outer - 1.0).floor() as i32).max(0);
    let y0 = ((center.y - outer - 1.0).floor() as i32).max(0);
    let x1 = ((center.x + outer + 1.0).ceil() as i32).min(canvas.width as i32);
    let y1 = ((center.y + outer + 1.0).ceil() as i32).min(canvas.height as i32);
    for y in y0..y1 {
        for x in x0..x1 {
            let dist = (f64::from(x) + 0.5 - center.x).hypot(f64::from(y) + 0.5 - center.y);
            let edge_dist = (dist - radius).abs();
            let cov = (half + 0.5 - edge_dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                let a = (f64::from(color.a) * cov).round().clamp(0.0, 255.0) as u8;
                canvas.blend_pixel(x, y, color.with_alpha(a));
            }
        }
    }
}

fn point_to_segment_dist(p: PointF, a: PointF, b: PointF) -> f64 {
    let vx = b.x - a.x;
    let vy = b.y - a.y;
    let len2 = vx * vx + vy * vy;
    if len2 <= 1e-9 {
        return p.distance_to(a);
    }
    let t = (((p.x - a.x) * vx + (p.y - a.y) * vy) / len2).clamp(0.0, 1.0);
    let proj = PointF::new(a.x + t * vx, a.y + t * vy);
    p.distance_to(proj)
}

fn draw_thick_segment(canvas: &mut RgbaImage, a: PointF, b: PointF, width: f64, color: Color) {
    let half = (width * 0.5).max(0.5);
    let x0 = ((a.x.min(b.x) - half - 1.0).floor() as i32).max(0);
    let y0 = ((a.y.min(b.y) - half - 1.0).floor() as i32).max(0);
    let x1 = ((a.x.max(b.x) + half + 1.0).ceil() as i32).min(canvas.width as i32);
    let y1 = ((a.y.max(b.y) + half + 1.0).ceil() as i32).min(canvas.height as i32);
    for y in y0..y1 {
        for x in x0..x1 {
            let d =
                point_to_segment_dist(PointF::new(f64::from(x) + 0.5, f64::from(y) + 0.5), a, b);
            let cov = (half + 0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                let a_byte = (f64::from(color.a) * cov).round().clamp(0.0, 255.0) as u8;
                canvas.blend_pixel(x, y, color.with_alpha(a_byte));
            }
        }
    }
}

fn draw_polyline(
    canvas: &mut RgbaImage,
    points: &[PointF],
    color: Color,
    width: f64,
    isolate_alpha: bool,
) {
    if points.is_empty() {
        return;
    }
    if points.len() == 1 {
        draw_filled_circle(canvas, points[0], (width * 0.5).max(1.0), color);
        return;
    }

    // Build smoothed midpoint polyline.
    let mut sampled = Vec::with_capacity(points.len() * 4);
    sampled.push(points[0]);
    if points.len() == 2 {
        sampled.push(points[1]);
    } else {
        for i in 1..points.len() - 1 {
            let prev = if i == 1 {
                points[0]
            } else {
                PointF::new(
                    0.5 * (points[i - 1].x + points[i].x),
                    0.5 * (points[i - 1].y + points[i].y),
                )
            };
            let ctrl = points[i];
            let next = if i + 1 == points.len() - 1 {
                points[i + 1]
            } else {
                PointF::new(
                    0.5 * (points[i].x + points[i + 1].x),
                    0.5 * (points[i].y + points[i + 1].y),
                )
            };
            for step in 1..=4 {
                let t = f64::from(step) / 4.0;
                let omt = 1.0 - t;
                sampled.push(PointF::new(
                    omt * omt * prev.x + 2.0 * omt * t * ctrl.x + t * t * next.x,
                    omt * omt * prev.y + 2.0 * omt * t * ctrl.y + t * t * next.y,
                ));
            }
        }
    }

    if isolate_alpha && color.a < 255 {
        // Compute per-pixel max coverage across segments so highlighter strokes don't self-darken.
        let half = (width * 0.5).max(0.5);
        let (mut min_x, mut min_y, mut max_x, mut max_y) =
            (sampled[0].x, sampled[0].y, sampled[0].x, sampled[0].y);
        for p in &sampled {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
        let x0 = ((min_x - half - 1.0).floor() as i32).max(0);
        let y0 = ((min_y - half - 1.0).floor() as i32).max(0);
        let x1 = ((max_x + half + 1.0).ceil() as i32).min(canvas.width as i32);
        let y1 = ((max_y + half + 1.0).ceil() as i32).min(canvas.height as i32);
        for y in y0..y1 {
            for x in x0..x1 {
                let pt = PointF::new(f64::from(x) + 0.5, f64::from(y) + 0.5);
                let mut min_d = f64::INFINITY;
                for seg in sampled.windows(2) {
                    let d = point_to_segment_dist(pt, seg[0], seg[1]);
                    if d < min_d {
                        min_d = d;
                    }
                }
                let cov = (half + 0.5 - min_d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let a = (f64::from(color.a) * cov).round().clamp(0.0, 255.0) as u8;
                    canvas.blend_pixel(x, y, color.with_alpha(a));
                }
            }
        }
    } else {
        for seg in sampled.windows(2) {
            draw_thick_segment(canvas, seg[0], seg[1], width, color);
        }
    }
}

/// A curved arrow: the shaft's points, then the head as `[tip, left wing, notch, right wing]`.
/// `None` when it has no length.
#[must_use]
pub fn arrow_shape(
    start: PointF,
    end: PointF,
    width: f64,
    scale: f64,
) -> Option<(Vec<PointF>, [PointF; 4])> {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let len = dx.hypot(dy);
    if len <= 1e-3 {
        return None;
    }
    let bend = (len * ARROW_BEND).min(ARROW_MAX_BEND * scale);
    let (mut nx, mut ny) = (dy / len, -dx / len);
    if ny > 0.2 || (ny.abs() <= 0.2 && nx > 0.0) {
        (nx, ny) = (-nx, -ny);
    }
    let ctrl = PointF::new(
        0.5 * (start.x + end.x) + nx * bend,
        0.5 * (start.y + end.y) + ny * bend,
    );

    // Arrowhead geometry aligned to tangent at `end`.
    let head_len = (4.0 * scale + width * 3.2).min(len * 0.6);
    let head_half_w = head_len * 0.62;
    let tx = end.x - ctrl.x;
    let ty = end.y - ctrl.y;
    let tlen = tx.hypot(ty).max(1e-6);
    let ux = tx / tlen;
    let uy = ty / tlen;
    let px = -uy;
    let py = ux;

    let base = PointF::new(end.x - ux * head_len, end.y - uy * head_len);
    let left_wing = PointF::new(base.x + px * head_half_w, base.y + py * head_half_w);
    let right_wing = PointF::new(base.x - px * head_half_w, base.y - py * head_half_w);

    // Stop shaft inside arrowhead so round cap doesn't protrude past tip.
    let stop = PointF::new(end.x - ux * head_len * 0.6, end.y - uy * head_len * 0.6);
    let steps = 20usize;
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f64 / steps as f64;
        let omt = 1.0 - t;
        pts.push(PointF::new(
            omt * omt * start.x + 2.0 * omt * t * ctrl.x + t * t * stop.x,
            omt * omt * start.y + 2.0 * omt * t * ctrl.y + t * t * stop.y,
        ));
    }
    let notch = PointF::new(end.x - ux * head_len * 0.78, end.y - uy * head_len * 0.78);
    Some((pts, [end, left_wing, notch, right_wing]))
}

fn draw_arrow(
    canvas: &mut RgbaImage,
    start: PointF,
    end: PointF,
    color: Color,
    width: f64,
    scale: f64,
) {
    let Some((shaft, [tip, left, notch, right])) = arrow_shape(start, end, width, scale) else {
        return;
    };
    for seg in shaft.windows(2) {
        draw_thick_segment(canvas, seg[0], seg[1], width, color);
    }
    fill_triangle(canvas, tip, left, notch, color);
    fill_triangle(canvas, tip, notch, right, color);
}

fn fill_triangle(canvas: &mut RgbaImage, a: PointF, b: PointF, c: PointF, color: Color) {
    let min_x = (a.x.min(b.x).min(c.x).floor() as i32).max(0);
    let min_y = (a.y.min(b.y).min(c.y).floor() as i32).max(0);
    let max_x = (a.x.max(b.x).max(c.x).ceil() as i32).min(canvas.width as i32);
    let max_y = (a.y.max(b.y).max(c.y).ceil() as i32).min(canvas.height as i32);

    let edge = |p0: PointF, p1: PointF, p: PointF| -> f64 {
        (p.x - p0.x) * (p1.y - p0.y) - (p.y - p0.y) * (p1.x - p0.x)
    };
    let area = edge(a, b, c);
    if area.abs() < 1e-6 {
        return;
    }
    for y in min_y..max_y {
        for x in min_x..max_x {
            let p = PointF::new(f64::from(x) + 0.5, f64::from(y) + 0.5);
            let e0 = edge(a, b, p);
            let e1 = edge(b, c, p);
            let e2 = edge(c, a, p);
            let inside = if area > 0.0 {
                e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0
            } else {
                e0 <= 0.0 && e1 <= 0.0 && e2 <= 0.0
            };
            if inside {
                canvas.blend_pixel(x, y, color);
            }
        }
    }
}

/// Signed distance from `p` to a rounded rectangle centered at `(cx, cy)` with half-extents `(hx, hy)`.
fn rounded_rect_sdf(p: PointF, rect: RectF, radius: f64) -> f64 {
    let cx = rect.x + rect.width * 0.5;
    let cy = rect.y + rect.height * 0.5;
    let hx = (rect.width * 0.5).max(0.0);
    let hy = (rect.height * 0.5).max(0.0);
    let r = radius.min(hx).min(hy).max(0.0);
    let qx = (p.x - cx).abs() - (hx - r);
    let qy = (p.y - cy).abs() - (hy - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

fn draw_rounded_box(
    canvas: &mut RgbaImage,
    rect: RectF,
    color: Color,
    width: f64,
    radius: f64,
    infill: bool,
) {
    let half = width * 0.5;
    let x0 = ((rect.x - half - 1.0).floor() as i32).max(0);
    let y0 = ((rect.y - half - 1.0).floor() as i32).max(0);
    let x1 = ((rect.right() + half + 1.0).ceil() as i32).min(canvas.width as i32);
    let y1 = ((rect.bottom() + half + 1.0).ceil() as i32).min(canvas.height as i32);
    let fill_color = color.with_alpha(BOX_FILL_ALPHA);

    for y in y0..y1 {
        for x in x0..x1 {
            let p = PointF::new(f64::from(x) + 0.5, f64::from(y) + 0.5);
            let sdf = rounded_rect_sdf(p, rect, radius);
            if infill && sdf < -half {
                canvas.blend_pixel(x, y, fill_color);
            }
            let stroke_cov = (half + 0.5 - sdf.abs()).clamp(0.0, 1.0);
            if stroke_cov > 0.0 {
                let a = (f64::from(color.a) * stroke_cov).round().clamp(0.0, 255.0) as u8;
                canvas.blend_pixel(x, y, color.with_alpha(a));
            }
        }
    }
}

fn draw_ellipse(canvas: &mut RgbaImage, rect: RectF, color: Color, width: f64, infill: bool) {
    let rx = (rect.width * 0.5).max(1.0);
    let ry = (rect.height * 0.5).max(1.0);
    let cx = rect.x + rx;
    let cy = rect.y + ry;
    let half = width * 0.5;
    let x0 = ((rect.x - half - 1.0).floor() as i32).max(0);
    let y0 = ((rect.y - half - 1.0).floor() as i32).max(0);
    let x1 = ((rect.right() + half + 1.0).ceil() as i32).min(canvas.width as i32);
    let y1 = ((rect.bottom() + half + 1.0).ceil() as i32).min(canvas.height as i32);
    let fill_color = color.with_alpha(BOX_FILL_ALPHA);

    for y in y0..y1 {
        for x in x0..x1 {
            let px = f64::from(x) + 0.5 - cx;
            let py = f64::from(y) + 0.5 - cy;
            let nx = px / rx;
            let ny = py / ry;
            let norm = nx.hypot(ny);
            // Approximate pixel distance from ellipse perimeter via gradient magnitude.
            let grad = (px / (rx * rx)).hypot(py / (ry * ry)).max(1e-6);
            let dist = (norm - 1.0) / grad;
            if infill && dist < -half {
                canvas.blend_pixel(x, y, fill_color);
            }
            let cov = (half + 0.5 - dist.abs()).clamp(0.0, 1.0);
            if cov > 0.0 {
                let a = (f64::from(color.a) * cov).round().clamp(0.0, 255.0) as u8;
                canvas.blend_pixel(x, y, color.with_alpha(a));
            }
        }
    }
}

fn draw_step_badge(canvas: &mut RgbaImage, center: PointF, number: u32, color: Color, scale: f64) {
    let radius = STEP_RADIUS * scale;
    let ring = STEP_RING * scale;
    draw_filled_circle(canvas, center, radius, color);
    draw_circle_ring(canvas, center, radius, ring, Color::rgb(255, 255, 255));
    let label = number.to_string();
    let ink = ink_for(color);
    let px_scale = ((if number >= 100 { 1.3 } else { 1.8 }) * scale)
        .round()
        .max(1.0) as i32;
    let total_w = (label.len() as i32 * 6 - 1) * px_scale;
    let total_h = 7 * px_scale;
    let start_x = (center.x - f64::from(total_w) * 0.5).round() as i32;
    let start_y = (center.y - f64::from(total_h) * 0.5).round() as i32;
    draw_bitmap_text(canvas, start_x, start_y, &label, px_scale, ink);
}

fn draw_text_label(
    canvas: &mut RgbaImage,
    pos: PointF,
    text: &str,
    color: Color,
    font_size: f64,
    scale: f64,
) {
    use cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping, SwashCache, Weight, Wrap};

    if text.trim().is_empty() || !(0.0..=512.0).contains(&font_size) {
        return;
    }
    let mut fonts = crate::FONTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let family = if cfg!(windows) {
        Family::Name("Segoe UI")
    } else {
        Family::SansSerif
    };
    let attrs = Attrs::new().family(family).weight(Weight::SEMIBOLD);
    if fonts.get_font_matches(&attrs).is_empty() {
        // Permit headless exports on minimal systems with no installed fonts.
        return bitmap_label(canvas, pos, text, color, font_size, scale);
    }
    let line_height = font_size.max(1.0) + 2.0 * scale;
    let mut buffer = Buffer::new_empty(Metrics::new(font_size.max(1.0) as f32, line_height as f32));
    buffer.set_wrap(&mut fonts, Wrap::None);
    buffer.set_text(&mut fonts, text, &attrs, Shaping::Advanced);
    let width = buffer
        .layout_runs()
        .map(|run| run.line_w)
        .fold(0.0, f32::max);
    let height = buffer.layout_runs().count() as f64 * line_height;
    let pad_x = LABEL_PAD_X * scale;
    let pad_y = LABEL_PAD_Y * scale;
    let rect = RectF::new(
        pos.x,
        pos.y,
        f64::from(width.ceil()) + 2.0 * pad_x,
        height + 2.0 * pad_y,
    );
    label_background(canvas, rect, color, scale);
    let ink = ink_for(color);
    let x0 = (pos.x + pad_x).round() as i32;
    let y0 = (pos.y + pad_y).round() as i32;
    buffer.draw(
        &mut fonts,
        &mut SwashCache::new(),
        cosmic_text::Color::rgb(ink.r, ink.g, ink.b),
        |x, y, _, _, pixel| {
            canvas.blend_pixel(
                x0.saturating_add(x),
                y0.saturating_add(y),
                Color::rgba(pixel.r(), pixel.g(), pixel.b(), pixel.a()),
            );
        },
    );
}

fn bitmap_label(
    canvas: &mut RgbaImage,
    pos: PointF,
    text: &str,
    color: Color,
    font_size: f64,
    scale: f64,
) {
    let px_scale = ((font_size / 8.0).round() as i32).max(1);
    let lines: Vec<&str> = text.split('\n').collect();
    let max_cols = lines
        .iter()
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(1)
        .max(1) as i32;
    let pad_x = (LABEL_PAD_X * scale).round() as i32;
    let pad_y = (LABEL_PAD_Y * scale).round() as i32;
    let line_h = 9 * px_scale;
    let tag_w = (max_cols * 6 - 1) * px_scale + 2 * pad_x;
    let tag_h = (lines.len() as i32) * line_h - 2 * px_scale + 2 * pad_y;
    let rect = RectF::new(pos.x, pos.y, f64::from(tag_w), f64::from(tag_h));

    label_background(canvas, rect, color, scale);
    let ink = ink_for(color);
    let base_x = pos.x.round() as i32 + pad_x;
    let base_y = pos.y.round() as i32 + pad_y;
    for (idx, line) in lines.iter().enumerate() {
        draw_bitmap_text(
            canvas,
            base_x,
            base_y + (idx as i32) * line_h,
            line,
            px_scale,
            ink,
        );
    }
}

fn label_background(canvas: &mut RgbaImage, rect: RectF, color: Color, scale: f64) {
    let x0 = (rect.x.floor() as i32).max(0);
    let y0 = (rect.y.floor() as i32).max(0);
    let x1 = (rect.right().ceil() as i32).min(canvas.width as i32);
    let y1 = (rect.bottom().ceil() as i32).min(canvas.height as i32);
    let radius = LABEL_RADIUS * scale;
    for y in y0..y1 {
        for x in x0..x1 {
            let p = PointF::new(f64::from(x) + 0.5, f64::from(y) + 0.5);
            let sdf = rounded_rect_sdf(p, rect, radius);
            let cov = (0.5 - sdf).clamp(0.0, 1.0);
            if cov > 0.0 {
                let a = (f64::from(color.a) * cov).round().clamp(0.0, 255.0) as u8;
                canvas.blend_pixel(x, y, color.with_alpha(a));
            }
        }
    }
}

#[cfg(test)]
#[test]
fn live_labels_preserve_case_and_accented_glyphs() {
    let mut fonts = crate::FONTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if fonts
        .get_font_matches(&cosmic_text::Attrs::new())
        .is_empty()
    {
        return;
    }
    drop(fonts);
    let render = |text: &str| {
        let mut canvas = RgbaImage::new_solid(240, 50, Color::rgb(0, 0, 0));
        draw_text_label(
            &mut canvas,
            PointF::new(4.0, 4.0),
            text,
            SWATCHES[1].color,
            20.0,
            1.25,
        );
        canvas.pixels
    };
    assert!(render("open") != render("OPEN"));
    assert!(render("café") != render("cafè"));
}

/// Minimal crisp 5x7 bitmap font covering digits, ASCII letters, and common punctuation.
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
        ],
        '3' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b00001, 0b10001, 0b01110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ],
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        '-' => [
            0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000,
        ],
        '.' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100,
        ],
        ':' => [
            0b00000, 0b01100, 0b01100, 0b00000, 0b01100, 0b01100, 0b00000,
        ],
        '!' => [
            0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100,
        ],
        '?' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b00100, 0b00000, 0b00100,
        ],
        ' ' => [0b00000; 7],
        _ => [
            0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11111,
        ],
    }
}

fn draw_bitmap_text(canvas: &mut RgbaImage, x: i32, y: i32, text: &str, scale: i32, color: Color) {
    let mut cursor_x = x;
    for ch in text.chars() {
        let rows = glyph_5x7(ch);
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if (bits & (1 << (4 - rx))) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            canvas.blend_pixel(
                                cursor_x + rx * scale + sx,
                                y + (ry as i32) * scale + sy,
                                color,
                            );
                        }
                    }
                }
            }
        }
        cursor_x += 6 * scale;
    }
}

// ---------------------------------------------------------------------------
// Capture Settle Time & Desktop Support Check
// (`ui_qt/snap/capture.py:settle_ms` & `ui_qt/snap/support.py`)
// ---------------------------------------------------------------------------

/// Minimum wait time (ms) after hiding our own windows before grabbing the screen.
pub const SNAP_SETTLE_MIN_MS: u32 = 34;
/// Wait floor (ms) on Hyprland when capturing through `grim`.
pub const SNAP_SETTLE_HYPRLAND_MS: u32 = 200;
/// Wait floor (ms) on macOS (`cocoa`) to let window hide transitions finish.
pub const SNAP_SETTLE_MACOS_MS: u32 = 300;
/// Minimum plausible display refresh rate (Hz); lower/missing values fall back to 60 Hz.
pub const SNAP_MIN_REFRESH_HZ: f64 = 24.0;

/// User-facing refusal reason on macOS when Screen Recording permission is not granted.
pub const SNAP_MAC_REASON: &str = "Screen Recording permission is required to capture screenshots. \
Open System Settings -> Privacy & Security -> Screen & System Audio Recording and allow RustyWhisper, \
then reopen RustyWhisper.";
/// User-facing refusal reason on Hyprland when `grim` is missing from `PATH`.
pub const SNAP_GRIM_REASON: &str = "Install grim to take screenshots on Hyprland.";
/// User-facing refusal reason on non-Hyprland Wayland sessions.
pub const SNAP_WAYLAND_REASON: &str = "Screenshots aren't supported on this Wayland desktop yet. \
Use X11 or Hyprland with grim.";
/// User-facing refusal reason on unsupported operating systems.
pub const SNAP_OTHER_REASON: &str = "Screenshots aren't supported on this system.";

/// Desktop environment probe inputs for [`snap_support`] and [`uses_grim`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapDesktop {
    /// Platform tag matching Python `sys.platform` (`"win32"`, `"darwin"`, `"linux"`, etc.).
    pub platform: String,
    /// Whether a Hyprland compositor session is active.
    pub hyprland: bool,
    /// Whether `grim` is available on `PATH`.
    pub grim: bool,
    /// Whether a Wayland session or Qt Wayland platform is active.
    pub wayland: bool,
    /// Whether macOS Screen Recording permission has been granted.
    pub macos_capture_granted: bool,
}

impl SnapDesktop {
    #[must_use]
    pub fn new(
        platform: impl Into<String>,
        hyprland: bool,
        grim: bool,
        wayland: bool,
        macos_capture_granted: bool,
    ) -> Self {
        Self {
            platform: platform.into(),
            hyprland,
            grim,
            wayland,
            macos_capture_granted,
        }
    }
}

/// Result of [`snap_support`] indicating whether Snap capture is available and any refusal reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapSupport {
    pub supported: bool,
    pub reason: String,
}

/// Whether Snap captures through `grim` on this desktop (Linux + Hyprland + `grim` on `PATH`).
#[must_use]
pub fn uses_grim(desktop: &SnapDesktop) -> bool {
    desktop.platform.starts_with("linux") && desktop.hyprland && desktop.grim
}

/// Determine whether Snap screen capture is supported on `desktop`, returning an empty reason
/// when supported or a user-facing explanation when unavailable.
#[must_use]
pub fn snap_support(desktop: &SnapDesktop) -> SnapSupport {
    if desktop.platform == "win32" {
        return SnapSupport {
            supported: true,
            reason: String::new(),
        };
    }
    if desktop.platform == "darwin" {
        if desktop.macos_capture_granted {
            return SnapSupport {
                supported: true,
                reason: String::new(),
            };
        }
        return SnapSupport {
            supported: false,
            reason: SNAP_MAC_REASON.to_owned(),
        };
    }
    if desktop.platform.starts_with("linux") {
        if desktop.hyprland {
            if desktop.grim {
                return SnapSupport {
                    supported: true,
                    reason: String::new(),
                };
            }
            return SnapSupport {
                supported: false,
                reason: SNAP_GRIM_REASON.to_owned(),
            };
        }
        if desktop.wayland {
            return SnapSupport {
                supported: false,
                reason: SNAP_WAYLAND_REASON.to_owned(),
            };
        }
        return SnapSupport {
            supported: true,
            reason: String::new(),
        };
    }
    SnapSupport {
        supported: false,
        reason: SNAP_OTHER_REASON.to_owned(),
    }
}

/// Wait time in milliseconds after hiding our own windows before grabbing the screen.
///
/// Mirrors `ui_qt/snap/capture.py:settle_ms`: at least 2 frames (`ceil(2000 / rate)` when
/// `rate >= 24.0` Hz) and at least 34 ms, with higher floors for Hyprland (`grim`: 200 ms)
/// and macOS (`cocoa`: 300 ms).
#[must_use]
pub fn settle_ms(refresh_rate_hz: Option<f64>, uses_grim: bool, is_cocoa: bool) -> u32 {
    let mut floor = SNAP_SETTLE_MIN_MS;
    if uses_grim {
        floor = floor.max(SNAP_SETTLE_HYPRLAND_MS);
    }
    if is_cocoa {
        floor = floor.max(SNAP_SETTLE_MACOS_MS);
    }
    let two_frames = match refresh_rate_hz {
        Some(rate) if rate.is_finite() && rate >= SNAP_MIN_REFRESH_HZ => {
            (2000.0 / rate).ceil() as u32
        }
        _ => SNAP_SETTLE_MIN_MS,
    };
    floor.max(two_frames)
}
