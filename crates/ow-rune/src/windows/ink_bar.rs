//! The drawing bar at the top of the screen during a walkthrough.
//!
//! Every control has a fixed width, so the bar's window can be sized to exactly fit it before
//! anything is drawn. A narrow screen moves whole groups to another row.
use super::ink;
use crate::icons;
use crate::live_ink::InkSession;
use crate::state::AppState;
use crate::theme::{Theme, font};
use ow_core::settings::{SnapRedactStyle, VALID_WALKTHROUGH_CAPTURE_DELAYS};
use ow_walkthrough::live::{Action, Tool, View};
use ow_walkthrough::snap::SWATCHES;
use rune::{Color, Cursor, El, Icon, LineCap, Shape, Tx, canvas_with, el, icon, row, text};
use std::time::Instant;

const BUTTON: f32 = 34.0;
const SWATCH: f32 = 26.0;
const ICON: f32 = 20.0;
const PAD: f32 = 6.0;
const SEPARATOR: f32 = 13.0;
const ROW_GAP: f32 = 4.0;
const DELAY_CHIP: f32 = 148.0;
const PICKER: [f32; 2] = [264.0, 170.0];
const PICKER_GAP: f32 = 7.0;
const FADED: f32 = 0.32;

/// A button with a word beside its icon: the icon, a gap, the word, and room around them.
const fn labeled(word: f32) -> f32 {
    ICON + 20.0 + word
}
const INFILL: f32 = labeled(23.0);
const REGION: f32 = labeled(39.0);
const WINDOW: f32 = labeled(46.0);
const KEEP: f32 = labeled(67.0);
const CLEAR: f32 = labeled(68.0);
const STYLES: [(SnapRedactStyle, &str, f32, &str); 3] = [
    (
        SnapRedactStyle::Blackout,
        "Blackout",
        63.0,
        "Blackout · Solid opaque cover over private details. Remembered for future screenshots.",
    ),
    (
        SnapRedactStyle::Blur,
        "Blur",
        36.0,
        "Blur · Soft blur over private details. Remembered for future screenshots.",
    ),
    (
        SnapRedactStyle::Pixelate,
        "Pixelate",
        58.0,
        "Pixelate · Mosaic blocks over private details. Remembered for future screenshots.",
    ),
];

struct ToolButton {
    tool: Tool,
    key: &'static str,
    name: &'static str,
    tip: &'static str,
    icon: &'static Icon,
}

const TOOLS: [ToolButton; 8] = [
    ToolButton {
        tool: Tool::Arrow,
        key: "arrow",
        name: "Arrow",
        tip: "Arrow (A) · Shift to align to 45° angles",
        icon: &icons::INK_ARROW,
    },
    ToolButton {
        tool: Tool::Box,
        key: "box",
        name: "Box",
        tip: "Box (B) · Shift for a square",
        icon: &icons::INK_BOX,
    },
    ToolButton {
        tool: Tool::Ellipse,
        key: "ellipse",
        name: "Ellipse",
        tip: "Ellipse (O) · Shift for a circle",
        icon: &icons::INK_ELLIPSE,
    },
    ToolButton {
        tool: Tool::Pen,
        key: "pen",
        name: "Pen",
        tip: "Pen (P)",
        icon: &icons::INK_PEN,
    },
    ToolButton {
        tool: Tool::Highlight,
        key: "highlight",
        name: "Highlighter",
        tip: "Highlighter (H)",
        icon: &icons::INK_HIGHLIGHTER,
    },
    ToolButton {
        tool: Tool::Text,
        key: "text",
        name: "Text",
        tip: "Text (T)",
        icon: &icons::INK_TEXT,
    },
    ToolButton {
        tool: Tool::Step,
        key: "step",
        name: "Step number",
        tip: "Step number (N)",
        icon: &icons::INK_STEP,
    },
    ToolButton {
        tool: Tool::Redact,
        key: "redact",
        name: "Redact",
        tip: "Redact (R) · Drag to cover private details (Blackout, Blur, or Pixelate)",
        icon: &icons::INK_REDACT,
    },
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Group {
    Tools,
    History,
    Colors,
    Styles,
    Area,
    Delay,
    Marks,
    Finish,
}

impl Group {
    fn width(self, auto: bool) -> f32 {
        match self {
            Self::Tools => TOOLS.len() as f32 * BUTTON,
            Self::History | Self::Finish => 2.0 * BUTTON,
            Self::Colors => SWATCHES.len() as f32 * SWATCH,
            Self::Styles => INFILL + 4.0 + STYLES.iter().map(|s| s.2).sum::<f32>() + 4.0 + BUTTON,
            Self::Area => REGION + WINDOW,
            Self::Delay => DELAY_CHIP,
            // Auto Mode has no camera button, so its × closes this group.
            Self::Marks => KEEP + CLEAR + if auto { BUTTON } else { 0.0 },
        }
    }
}

/// The bar's groups, in rows that fit `room`.
fn rows(auto: bool, room: f32) -> Vec<Vec<Group>> {
    let groups: &[Group] = if auto {
        &[
            Group::Tools,
            Group::Colors,
            Group::Styles,
            Group::Area,
            Group::Delay,
            Group::Marks,
        ]
    } else {
        &[
            Group::Tools,
            Group::History,
            Group::Colors,
            Group::Styles,
            Group::Area,
            Group::Marks,
            Group::Finish,
        ]
    };
    let mut rows: Vec<Vec<Group>> = vec![vec![]];
    let mut x = PAD;
    for &group in groups {
        let width = group.width(auto);
        let first = rows.last().is_none_or(Vec::is_empty);
        if !first && x + SEPARATOR + width + PAD > room {
            rows.push(vec![]);
            x = PAD;
        } else if !first {
            x += SEPARATOR;
        }
        if let Some(row) = rows.last_mut() {
            row.push(group);
        }
        x += width;
    }
    rows
}

fn row_width(row: &[Group], auto: bool) -> f32 {
    let gaps = row.len().saturating_sub(1) as f32 * SEPARATOR;
    2.0 * PAD + gaps + row.iter().map(|g| g.width(auto)).sum::<f32>()
}

/// The bar's own size on a screen with `room` points across.
#[must_use]
pub fn bar_size(auto: bool, room: f32) -> [f32; 2] {
    let rows = rows(auto, room);
    let width = rows.iter().map(|r| row_width(r, auto)).fold(0.0, f32::max);
    let lines = rows.len() as f32;
    [width, lines * BUTTON + (lines - 1.0) * ROW_GAP + 2.0 * PAD]
}

/// The size of the bar's window, which also holds the delay picker while it is open.
#[must_use]
pub fn window_size(auto: bool, room: f32, picker: bool) -> [f32; 2] {
    let [w, h] = bar_size(auto, room);
    if picker {
        [w.max(PICKER[0]), h + PICKER_GAP + PICKER[1]]
    } else {
        [w, h]
    }
}

/// White on dark looks, black on light ones, as the Python app's overlay tints.
fn wash(t: &Theme, alpha: u8) -> Color {
    let base = if t.dark { Color::WHITE } else { Color::BLACK };
    base.alpha(f32::from(alpha) / 255.0)
}

fn swatch(index: usize) -> Color {
    ink::color(SWATCHES[index % SWATCHES.len()].color)
}

fn send(action: Action) -> impl Fn(&mut AppState, &mut Tx) + 'static {
    move |s, tx| ink::perform(s, None, action.clone(), tx)
}

/// One control: a full-height press target around a rounded, tinted face.
struct Control {
    key: String,
    name: &'static str,
    tip: String,
    width: f32,
    /// The face's fill, at rest and under the pointer.
    fill: [Color; 2],
    enabled: bool,
}

impl Control {
    fn new(t: &Theme, key: impl Into<String>, name: &'static str, tip: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            name,
            tip: tip.into(),
            width: BUTTON,
            fill: [Color::TRANSPARENT, wash(t, 24)],
            enabled: true,
        }
    }

    fn on(mut self, t: &Theme, on: bool) -> Self {
        if on {
            self.fill = [wash(t, 36), wash(t, 36)];
        }
        self
    }

    fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    fn view(self, face: El, press: impl Fn(&mut AppState, &mut Tx) + 'static) -> El {
        let mut cell = el()
            .key(self.key)
            .role("button")
            .label(self.name)
            .help(self.tip)
            .size(self.width, BUTTON)
            .shrink_by(0.0)
            .center();
        let mut face = face
            .size(self.width - 4.0, BUTTON - 4.0)
            .radius(8.0)
            .fill(self.fill[0]);
        if self.enabled {
            cell = cell
                .focusable(true)
                .cursor(Cursor::Pointer)
                .hover_group()
                .on_press(press);
            face = face.group_fill(self.fill[1]);
        } else {
            cell = cell.aria_disabled(true).hit();
        }
        cell.child(face)
    }
}

fn face(glyph: &'static Icon, color: Color) -> El {
    row().center().child(icon(glyph, ICON).color(color))
}

fn word(t: &Theme, label: &'static str) -> El {
    text(label)
        .font(font(12.0, 500.0))
        .color(t.text)
        .max_lines(1)
}

/// An icon or a tick box, then a word.
fn labeled_face(t: &Theme, mark: El, label: &'static str, enabled: bool) -> El {
    row()
        .center_y()
        .pl(6.0)
        .gap(4.0)
        .opacity(if enabled { 1.0 } else { FADED })
        .child(mark)
        .child(word(t, label))
}

fn tick_box(t: &Theme, on: bool) -> El {
    icon(
        if on {
            &icons::INK_TICKED
        } else {
            &icons::INK_UNTICKED
        },
        ICON,
    )
    .color(if on { t.accent } else { t.text })
}

/// The whole bar window: the bar, and the delay picker under its chip while that is open.
#[must_use]
pub fn bar_window(ink: &InkSession, t: &Theme, room: f32) -> El {
    let v = ink.live.view(None);
    let auto = v.auto_mode;
    let rows = rows(auto, room);
    let [w, h] = bar_size(auto, room);
    let mut lines = rune::col()
        .key("ink-bar")
        .role("toolbar")
        .label("Drawing tools")
        .size(w, h)
        .padding(PAD)
        .gap(ROW_GAP)
        .radius(12.0)
        .fill(t.pill.alpha(1.0))
        .border(1.0, t.pill_border);
    let mut chip = [0.0, 0.0];
    for (line, groups) in rows.iter().enumerate() {
        let mut out = row().h(BUTTON).center_y();
        let mut x = PAD;
        for (i, &group) in groups.iter().enumerate() {
            if i > 0 {
                out = out.child(
                    el().size(SEPARATOR, BUTTON)
                        .shrink_by(0.0)
                        .center()
                        .child(el().size(1.0, BUTTON - 16.0).fill(t.pill_border)),
                );
                x += SEPARATOR;
            }
            if group == Group::Delay {
                chip = [x, PAD + (line + 1) as f32 * BUTTON + line as f32 * ROW_GAP];
            }
            out = out.children(controls(group, ink, &v, t));
            x += group.width(auto);
        }
        lines = lines.child(out);
    }
    let mut root = el()
        .key("ink-bar-window")
        .w_full()
        .h_full()
        .child(lines.absolute(0.0, 0.0));
    if ink.delay_open {
        let left = chip[0].min(w - PICKER[0]).max(0.0);
        root = root
            .on_press(|s: &mut AppState, _: &mut Tx| close_picker(s))
            .on_hover_change(|s: &mut AppState, inside, tx: &mut Tx| {
                if let Some(ink) = &mut s.ink_session {
                    ink.delay_left = (!inside).then(Instant::now);
                    tx.wake_after(std::time::Duration::from_millis(100));
                }
            })
            .child(delay_picker(&v, t).absolute(left, chip[1] + PICKER_GAP));
    }
    root
}

fn close_picker(s: &mut AppState) {
    if let Some(ink) = &mut s.ink_session {
        ink.delay_open = false;
        ink.delay_left = None;
    }
}

fn controls(group: Group, ink: &InkSession, v: &View, t: &Theme) -> Vec<El> {
    let redacting = v.tool == Some(Tool::Redact);
    match group {
        Group::Tools => TOOLS.iter().map(|b| tool_button(b, v, t)).collect(),
        Group::History => vec![
            history_button(t, "ink-undo", "Undo", "Undo (Ctrl+Z)", &icons::INK_UNDO, {
                v.can_undo || ink.label.is_some()
            })(Action::Undo),
            history_button(
                t,
                "ink-redo",
                "Redo",
                "Redo (Ctrl+Shift+Z)",
                &icons::INK_REDO,
                v.can_redo && ink.label.is_none(),
            )(Action::Redo),
        ],
        Group::Colors => (0..SWATCHES.len())
            .map(|i| color_button(i, v, redacting, t))
            .collect(),
        Group::Styles => {
            let shapes = matches!(v.tool, Some(Tool::Box | Tool::Ellipse));
            let mut infill = Control::new(
                t,
                "ink-infill",
                "Infill",
                "Fill new boxes and ellipses with a light tint; off leaves only the outline. Remembered for future screenshots.",
            )
            .on(t, v.infill && shapes)
            .enabled(shapes);
            infill.width = INFILL;
            vec![
                infill.view(
                    labeled_face(t, tick_box(t, v.infill), "Infill", shapes),
                    send(Action::Infill { enabled: !v.infill }),
                ),
                redact_styles(v, redacting, t),
                Control::new(
                    t,
                    "ink-snap-edges",
                    "Snap to edges",
                    "Snap to corners and window edges (S)",
                )
                .on(t, v.snap_edges)
                .view(
                    face(
                        &icons::INK_SNAP,
                        if v.snap_edges { t.accent } else { t.text },
                    ),
                    send(Action::SnapEdges {
                        enabled: !v.snap_edges,
                    }),
                ),
            ]
        }
        Group::Area => {
            let window_picked = ink.live.board().window_picked();
            let what = if v.auto_mode {
                "for automatic screenshots"
            } else {
                "to capture"
            };
            [
                (
                    Tool::Region,
                    "ink-region",
                    "Region",
                    REGION,
                    &icons::INK_SNAP,
                    format!("Select an area {what}; close its × to capture the whole screen"),
                    v.has_region && !window_picked,
                ),
                (
                    Tool::Window,
                    "ink-window",
                    "Window",
                    WINDOW,
                    &icons::INK_WINDOW,
                    format!("Pick a window {what}; close its × to capture the whole screen"),
                    window_picked,
                ),
            ]
            .into_iter()
            .map(|(tool, key, name, width, glyph, tip, picked)| {
                let on = picked || v.tool == Some(tool);
                let mut control = Control::new(t, key, name, tip).on(t, on);
                control.width = width;
                let mark = icon(glyph, ICON).color(if on { t.accent } else { t.text });
                control.view(
                    labeled_face(t, mark, name, true),
                    send(Action::Tool { tool }),
                )
            })
            .collect()
        }
        Group::Delay => vec![delay_chip(v, t)],
        Group::Marks => {
            let keep_key = if ink.shortcuts[0] {
                "F8"
            } else {
                "K while drawing"
            };
            let clear_key = if ink.shortcuts[1] {
                "F9"
            } else {
                "C while drawing"
            };
            let mut keep = Control::new(
                t,
                "ink-keep",
                "Keep marks",
                format!("Keep marks ({keep_key})"),
            )
            .on(t, v.keep);
            keep.width = KEEP;
            let mut clear = Control::new(
                t,
                "ink-clear",
                "Clear marks",
                format!("Clear marks ({clear_key})"),
            );
            clear.width = CLEAR;
            let mut out = vec![
                keep.view(
                    labeled_face(t, tick_box(t, v.keep), "Keep marks", true),
                    send(Action::Keep { enabled: !v.keep }),
                ),
                clear.view(
                    labeled_face(
                        t,
                        icon(&icons::INK_CLEAR, ICON).color(t.text),
                        "Clear marks",
                        true,
                    ),
                    send(Action::Clear),
                ),
            ];
            if v.auto_mode {
                out.push(drop_button(ink, t));
            }
            out
        }
        Group::Finish => {
            let mut snap = Control::new(
                t,
                "ink-snap-now",
                "Take screenshot",
                "Take screenshot (Enter while drawing)",
            );
            snap.fill = [t.accent, t.accent_soft];
            vec![
                drop_button(ink, t),
                snap.view(face(&icons::CAMERA, Color::WHITE), send(Action::Capture)),
            ]
        }
    }
}

fn tool_button(b: &'static ToolButton, v: &View, t: &Theme) -> El {
    let on = v.tool == Some(b.tool);
    let ink = if b.tool == Tool::Redact {
        t.text
    } else {
        swatch(v.color)
    };
    let pin = if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    };
    let mut control = Control::new(
        t,
        format!("ink-tool-{}", b.key),
        b.name,
        format!("{} · Hold {pin} to pin", b.tip),
    );
    if on {
        control.fill = [ink.alpha(34.0 / 255.0), ink.alpha(46.0 / 255.0)];
    }
    control
        .view(
            face(b.icon, if on { ink } else { t.text }),
            send(Action::Tool { tool: b.tool }),
        )
        .role("radio")
        .checked(on)
}

fn history_button(
    t: &Theme,
    key: &'static str,
    name: &'static str,
    tip: &'static str,
    glyph: &'static Icon,
    enabled: bool,
) -> impl FnOnce(Action) -> El {
    let control = Control::new(t, key, name, tip).enabled(enabled);
    let mark = face(glyph, t.text.alpha(if enabled { 1.0 } else { FADED }));
    move |action| control.view(mark, send(action))
}

fn drop_button(ink: &InkSession, t: &Theme) -> El {
    let can_drop = ink.live.board().can_drop();
    let (name, tip, enabled) = if can_drop {
        (
            "Put down tool",
            "Put the tool down and return to the desktop (Esc)",
            true,
        )
    } else if ink.live.standalone() {
        ("Close drawing bar", "Close the drawing bar", true)
    } else {
        (
            "Put down tool",
            "No tool is selected, so there is nothing to put down. Cancel or Done on the walkthrough column ends the walkthrough.",
            false,
        )
    };
    Control::new(t, "ink-drop", name, tip)
        .enabled(enabled)
        .view(
            face(
                &icons::INK_DROP,
                t.text.alpha(if enabled { 1.0 } else { FADED }),
            ),
            move |s: &mut AppState, tx: &mut Tx| {
                if can_drop {
                    ink::perform(s, None, Action::Drop, tx);
                } else {
                    ink::end(s);
                }
            },
        )
}

fn color_button(index: usize, v: &View, redacting: bool, t: &Theme) -> El {
    let on = v.color == index;
    let ring = |alpha: f32| t.text.alpha(alpha);
    let mut cell = el()
        .key(format!("ink-color-{index}"))
        .role("radio")
        .label(SWATCHES[index].name)
        .checked(on)
        .size(SWATCH, BUTTON)
        .shrink_by(0.0)
        .center();
    let mut face = el()
        .size(24.0, 24.0)
        .radius(12.0)
        .center()
        .opacity(if redacting { FADED } else { 1.0 })
        .border(2.0, if on { ring(1.0) } else { Color::TRANSPARENT })
        .child(
            el().size(17.0, 17.0)
                .radius(8.5)
                .fill(swatch(index))
                .border(1.0, Color::BLACK.alpha(60.0 / 255.0)),
        );
    if redacting {
        cell = cell
            .help("Redactions use Blackout, Blur, or Pixelate instead of a colour.")
            .aria_disabled(true)
            .hit();
    } else {
        if !on {
            face = face.group_border(ring(0.35));
        }
        cell = cell
            .help(format!("{} ({})", SWATCHES[index].name, index + 1))
            .focusable(true)
            .cursor(Cursor::Pointer)
            .hover_group()
            .on_press(send(Action::Color { index }));
    }
    cell.child(face)
}

fn redact_styles(v: &View, enabled: bool, t: &Theme) -> El {
    let mut track = row()
        .key("ink-redact-styles")
        .role("radiogroup")
        .label("Redaction style")
        .h(29.0)
        .mx(4.0)
        .shrink_by(0.0)
        .center_y()
        .radius(8.0)
        .fill(wash(t, 14))
        .border(1.0, t.pill_border)
        .opacity(if enabled { 1.0 } else { FADED });
    for (style, name, width, tip) in STYLES {
        let on = v.redact_style == style;
        let ink = if on && enabled {
            t.accent
        } else {
            t.text.alpha(if on { 1.0 } else { 0.78 })
        };
        let mut cell = el()
            .key(format!("ink-redact-{}", name.to_lowercase()))
            .role("radio")
            .label(name)
            .checked(on)
            .size(width, 29.0)
            .shrink_by(0.0)
            .center();
        let mut face = row()
            .size(width - 5.0, 25.0)
            .radius(6.0)
            .center()
            .fill(if on { wash(t, 36) } else { Color::TRANSPARENT })
            .child(text(name).font(font(12.0, 500.0)).color(ink).max_lines(1));
        if enabled {
            if !on {
                face = face.group_fill(wash(t, 20));
            }
            cell = cell
                .help(tip)
                .focusable(true)
                .cursor(Cursor::Pointer)
                .hover_group()
                .on_press(send(Action::RedactStyle { style }));
        } else {
            cell = cell
                .help(format!(
                    "{name} · Select Redact (R) to switch redaction style."
                ))
                .aria_disabled(true)
                .hit();
        }
        track = track.child(cell.child(face));
    }
    track
}

/// "Delay · 2s", or the countdown of the screenshot that is coming.
fn delay_chip(v: &View, t: &Theme) -> El {
    let counting = v.countdown_ms > 0;
    let ink = if counting || v.delay > 0 {
        t.accent
    } else {
        t.muted
    };
    let left = (v.countdown_ms as f32 / (f32::from(v.delay.max(1)) * 1000.0)).min(1.0);
    let rail = t.border_strong;
    let clock = canvas_with(move |_, _| {
        let round = |to: f32| -> Vec<[f32; 2]> {
            (0..=40)
                .map(|i| {
                    let a = to * std::f32::consts::TAU * i as f32 / 40.0;
                    [9.0 + 8.0 * a.sin(), 9.0 - 8.0 * a.cos()]
                })
                .collect()
        };
        let shape = Shape::new().stroke(round(1.0), 1.6, if counting { rail } else { ink });
        if counting {
            shape.stroke(round(left), 1.8, ink)
        } else {
            shape
                .line([9.0, 4.0], [9.0, 9.0], 1.8, LineCap::Round, ink)
                .line([9.0, 9.0], [12.0, 11.0], 1.8, LineCap::Round, ink)
        }
        .view_box(18.0, 18.0)
    })
    .size(18.0, 18.0)
    .shrink_by(0.0)
    .a11y_hidden();
    let label = if counting {
        format!("Snap in {:.1}s", v.countdown_ms as f32 / 1000.0)
    } else if v.delay > 0 {
        format!("Delay · {}s", v.delay)
    } else {
        "Delay · Instant".to_owned()
    };
    let mut chip = row()
        .key("ink-delay")
        .role("button")
        .label(if v.delay > 0 {
            format!("Capture delay: {} seconds", v.delay)
        } else {
            "Capture delay: instant".to_owned()
        })
        .help("Wait after each click or mark before taking a screenshot. Keep drawing to restart the countdown. Esc while drawing cancels a pending shot.")
        .size(DELAY_CHIP, BUTTON)
        .shrink_by(0.0)
        .pl(10.0)
        .center_y()
        .gap(7.0)
        .radius(10.0)
        .fill(if counting { t.tint } else { t.surface })
        .hover_fill(if counting { t.tint } else { t.hover })
        .border(1.0, if counting { t.accent.alpha(0.45) } else { t.border })
        .focusable(true)
        .cursor(Cursor::Pointer)
        .on_press(|s: &mut AppState, _: &mut Tx| {
            if let Some(ink) = &mut s.ink_session {
                ink.delay_open = !ink.delay_open;
                ink.delay_left = None;
            }
        })
        .child(clock)
        .child(
            text(label)
                .font(font(12.0, 400.0))
                .color(t.text)
                .max_lines(1)
                .grow(1.0),
        );
    chip = if counting {
        chip.child(
            el().key("ink-delay-cancel")
                .role("button")
                .label("Cancel this screenshot")
                .size(27.0, BUTTON)
                .center()
                .cursor(Cursor::Pointer)
                .on_press(ink::cancel_shot)
                .child(icon(&icons::INK_DROP, 14.0).color(ink)),
        )
    } else {
        chip.child(
            el().size(20.0, BUTTON)
                .shrink_by(0.0)
                .center()
                .child(icon(&icons::CHEVRON_DOWN, 12.0).color(ink)),
        )
    };
    chip
}

fn delay_picker(v: &View, t: &Theme) -> El {
    let mut options = row().flex_wrap().gap(4.0).w(244.0);
    for &seconds in VALID_WALKTHROUGH_CAPTURE_DELAYS {
        let on = v.delay == seconds;
        options = options.child(
            row()
                .key(format!("ink-delay-{seconds}"))
                .role("radio")
                .label(if seconds == 0 {
                    "Instant".to_owned()
                } else {
                    format!("{seconds} seconds")
                })
                .checked(on)
                .focusable(true)
                .cursor(Cursor::Pointer)
                .size(76.0, 36.0)
                .center()
                .radius(8.0)
                .fill(if on { t.tint } else { t.surface })
                .hover_fill(if on { t.tint } else { t.hover })
                .border(1.0, if on { t.accent } else { t.border })
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    close_picker(s);
                    ink::perform(s, None, Action::Delay { seconds }, tx);
                })
                .child(
                    text(if seconds == 0 {
                        "Instant".to_owned()
                    } else {
                        format!("{seconds}s")
                    })
                    .font(font(12.0, 500.0))
                    .color(if on { t.accent } else { t.text }),
                ),
        );
    }
    rune::col()
        .key("ink-delay-picker")
        .role("dialog")
        .label("Screenshot delay")
        .size(PICKER[0], PICKER[1])
        .pl(14.0)
        .pt(14.0)
        .radius(14.0)
        .fill(t.pill.alpha(1.0))
        .border(1.0, t.pill_border)
        .hit()
        .child(
            text("Screenshot delay")
                .font(font(13.0, 400.0).lh(20.0))
                .color(t.text),
        )
        .child(
            text("Restarts after each click or mark")
                .font(font(11.0, 400.0).lh(18.0))
                .color(t.muted),
        )
        .child(options.mt(14.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_is_as_wide_as_its_controls_and_wraps_on_a_narrow_screen() {
        assert_eq!(bar_size(true, 1904.0), [1277.0, 46.0]);
        assert_eq!(bar_size(false, 1904.0), [1244.0, 46.0]);
        for auto in [true, false] {
            for room in [560.0, 900.0, 1008.0] {
                let [w, h] = bar_size(auto, room);
                assert!(w <= room, "{w} on {room}");
                assert!(h > 46.0);
            }
        }
        // Wrapping moves groups. It never drops one.
        assert_eq!(rows(true, 560.0).concat(), rows(true, 1904.0).concat());
    }
}
