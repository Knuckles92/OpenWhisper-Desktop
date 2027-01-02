//! The drawing bar at the top of the screen during a walkthrough.
//!
//! Compact single-row primary bar (drawing tools, capture target, and either Auto controls or
//! the single unified Snap button), paired with a contextual sub-row that drops down only while
//! a drawing tool is held so zero disabled controls take up permanent screen space.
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
const SUB_BUTTON: f32 = 32.0;
const SWATCH: f32 = 26.0;
const ICON: f32 = 20.0;
const PAD: f32 = 6.0;
const SUB_PAD: f32 = 5.0;
const SEPARATOR: f32 = 13.0;
const ROW_GAP: f32 = 4.0;
const SUB_GAP: f32 = 6.0;
const DELAY_CHIP: f32 = 122.0;
const AUTO_HOLD_CHIP: f32 = 82.0;
const DELAYED_3S: f32 = 42.0;
const SNAP_BTN: f32 = 82.0;
const PICKER: [f32; 2] = [264.0, 170.0];
const PICKER_GAP: f32 = 7.0;
const FADED: f32 = 0.32;

/// A button with a word beside its icon: the icon, a gap, the word, and room around them.
const fn labeled(word: f32) -> f32 {
    ICON + 20.0 + word
}
const INFILL: f32 = labeled(26.0);
const SCREEN: f32 = labeled(40.0);
const WINDOW: f32 = labeled(46.0);
const AREA: f32 = labeled(30.0);
const KEEP: f32 = labeled(66.0);
const CLEAR: f32 = labeled(38.0);

const QUICK_DELAY_CYCLE: [u16; 4] = [0, 1, 2, 3];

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

/// Whether `tool` is one of the 8 drawing/annotation tools that owns the contextual sub-row.
#[must_use]
pub const fn is_drawing_tool(tool: Option<Tool>) -> bool {
    matches!(
        tool,
        Some(
            Tool::Arrow
                | Tool::Box
                | Tool::Ellipse
                | Tool::Pen
                | Tool::Highlight
                | Tool::Text
                | Tool::Step
                | Tool::Redact
        )
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Group {
    Tools,
    History,
    Area,
    AutoControls,
    Finish,
}

impl Group {
    fn width(self, standalone: bool, sub_open: bool) -> f32 {
        match self {
            Self::Tools => TOOLS.len() as f32 * BUTTON,
            Self::History => 2.0 * BUTTON,
            Self::Area => SCREEN + WINDOW + AREA,
            Self::AutoControls => {
                DELAY_CHIP
                    + 4.0
                    + AUTO_HOLD_CHIP
                    + if standalone && !sub_open { BUTTON } else { 0.0 }
            }
            Self::Finish => {
                DELAYED_3S
                    + 4.0
                    + SNAP_BTN
                    + if standalone && !sub_open {
                        4.0 + BUTTON
                    } else {
                        0.0
                    }
            }
        }
    }
}

/// Primary bar's groups, in rows that fit `room`.
fn rows(auto: bool, standalone: bool, sub_open: bool, room: f32) -> Vec<Vec<Group>> {
    let groups: &[Group] = if auto {
        &[Group::Tools, Group::Area, Group::AutoControls]
    } else {
        &[Group::Tools, Group::History, Group::Area, Group::Finish]
    };
    let mut rows: Vec<Vec<Group>> = vec![vec![]];
    let mut x = PAD;
    for &group in groups {
        let width = group.width(standalone, sub_open);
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

fn row_width(row: &[Group], standalone: bool, sub_open: bool) -> f32 {
    let gaps = row.len().saturating_sub(1) as f32 * SEPARATOR;
    2.0 * PAD
        + gaps
        + row
            .iter()
            .map(|g| g.width(standalone, sub_open))
            .sum::<f32>()
}

/// Width of the contextual sub-row for the active drawing tool.
fn sub_row_size(tool: Tool) -> [f32; 2] {
    let style_w = match tool {
        Tool::Redact => STYLES.iter().map(|s| s.2).sum::<f32>() + 8.0,
        Tool::Box | Tool::Ellipse => SWATCHES.len() as f32 * SWATCH + 4.0 + INFILL,
        _ => SWATCHES.len() as f32 * SWATCH,
    };
    let snap_edges_w = if matches!(tool, Tool::Arrow | Tool::Box | Tool::Ellipse) {
        BUTTON
    } else {
        0.0
    };
    let marks_w = snap_edges_w + KEEP + CLEAR + BUTTON;
    let w = 2.0 * SUB_PAD + style_w + SEPARATOR + marks_w;
    [w, SUB_BUTTON + 2.0 * SUB_PAD]
}

/// The primary bar's own size on a screen with `room` points across.
#[must_use]
pub fn bar_size(auto: bool, room: f32) -> [f32; 2] {
    primary_bar_size(auto, false, false, room)
}

fn primary_bar_size(auto: bool, standalone: bool, sub_open: bool, room: f32) -> [f32; 2] {
    let rows = rows(auto, standalone, sub_open, room);
    let width = rows
        .iter()
        .map(|r| row_width(r, standalone, sub_open))
        .fold(0.0, f32::max);
    let lines = rows.len() as f32;
    [width, lines * BUTTON + (lines - 1.0) * ROW_GAP + 2.0 * PAD]
}

/// Total bounding size of the bar window (primary bar + optional contextual sub-row + optional delay picker).
#[must_use]
pub fn window_size(
    auto: bool,
    room: f32,
    sub_tool: Option<Tool>,
    standalone: bool,
    picker: bool,
) -> [f32; 2] {
    let active_sub = sub_tool.filter(|t| is_drawing_tool(Some(*t)));
    let [pw, ph] = primary_bar_size(auto, standalone, active_sub.is_some(), room);
    let mut w = pw;
    let mut h = ph;
    if let Some(tool) = active_sub {
        let [sw, sh] = sub_row_size(tool);
        w = w.max(sw);
        h += SUB_GAP + sh;
    }
    if picker {
        w = w.max(PICKER[0]);
        h = h.max(ph + PICKER_GAP + PICKER[1]);
    }
    [w, h]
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
    height: f32,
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
            height: BUTTON,
            fill: [Color::TRANSPARENT, wash(t, 24)],
            enabled: true,
        }
    }

    fn sub(mut self) -> Self {
        self.height = SUB_BUTTON;
        self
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
            .size(self.width, self.height)
            .shrink_by(0.0)
            .center();
        let mut face = face
            .size(self.width - 4.0, self.height - 4.0)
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

/// The whole bar window: primary bar, contextual sub-row (only while a drawing tool is held),
/// and optional right-click delay picker.
#[must_use]
pub fn bar_window(ink: &InkSession, t: &Theme, room: f32) -> El {
    let v = ink.live.view(None);
    let auto = v.auto_mode;
    let standalone = ink.live.standalone();
    let active_sub = v.tool.filter(|tool| is_drawing_tool(Some(*tool)));
    let rows = rows(auto, standalone, active_sub.is_some(), room);
    let [pw, ph] = primary_bar_size(auto, standalone, active_sub.is_some(), room);
    let [win_w, _] = window_size(auto, room, v.tool, standalone, ink.delay_open);
    let primary_left = ((win_w - pw) / 2.0).max(0.0).round();

    let mut lines = rune::col()
        .key("ink-bar")
        .role("toolbar")
        .label("Drawing tools")
        .size(pw, ph)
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
            if group == Group::AutoControls {
                chip = [
                    primary_left + x,
                    PAD + (line + 1) as f32 * BUTTON + line as f32 * ROW_GAP,
                ];
            }
            out = out.children(controls(group, ink, &v, t, active_sub.is_some()));
            x += group.width(standalone, active_sub.is_some());
        }
        lines = lines.child(out);
    }

    let mut root = el()
        .key("ink-bar-window")
        .w_full()
        .h_full()
        .child(lines.absolute(primary_left, 0.0));

    if let Some(tool) = active_sub {
        let [sw, sh] = sub_row_size(tool);
        let sub_left = ((win_w - sw) / 2.0).max(0.0).round();
        root = root
            .child(contextual_sub_bar(ink, &v, tool, t, [sw, sh]).absolute(sub_left, ph + SUB_GAP));
    }

    if ink.delay_open {
        let left = chip[0].min(win_w - PICKER[0]).max(0.0);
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

fn contextual_sub_bar(ink: &InkSession, v: &View, tool: Tool, t: &Theme, [w, h]: [f32; 2]) -> El {
    let mut bar = row()
        .key("ink-sub-bar")
        .role("toolbar")
        .label("Active tool options")
        .size(w, h)
        .padding(SUB_PAD)
        .center_y()
        .radius(10.0)
        .fill(t.pill.alpha(1.0))
        .border(1.0, t.pill_border);

    match tool {
        Tool::Redact => {
            bar = bar.child(redact_styles(v, t));
        }
        Tool::Box | Tool::Ellipse => {
            for i in 0..SWATCHES.len() {
                bar = bar.child(color_button(i, v, t));
            }
            let mut infill = Control::new(
                t,
                "ink-infill",
                "Infill",
                "Fill new boxes and ellipses with a light tint; off leaves only the outline.",
            )
            .sub()
            .on(t, v.infill);
            infill.width = INFILL;
            bar = bar.child(el().w(4.0)).child(infill.view(
                labeled_face(t, tick_box(t, v.infill), "Infill", true),
                send(Action::Infill { enabled: !v.infill }),
            ));
        }
        _ => {
            for i in 0..SWATCHES.len() {
                bar = bar.child(color_button(i, v, t));
            }
        }
    }

    bar = bar.child(
        el().size(SEPARATOR, SUB_BUTTON)
            .shrink_by(0.0)
            .center()
            .child(el().size(1.0, SUB_BUTTON - 14.0).fill(t.pill_border)),
    );

    if matches!(tool, Tool::Arrow | Tool::Box | Tool::Ellipse) {
        bar = bar.child(
            Control::new(
                t,
                "ink-snap-edges",
                "Snap to edges",
                "Snap to corners and window edges (S)",
            )
            .sub()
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
        );
    }

    let keep_key = if ink.shortcuts[0] { "F8" } else { "K" };
    let clear_key = if ink.shortcuts[1] { "F9" } else { "C" };
    let mut keep = Control::new(
        t,
        "ink-keep",
        "Keep marks",
        format!("Keep marks across screenshots ({keep_key})"),
    )
    .sub()
    .on(t, v.keep);
    keep.width = KEEP;
    let mut clear = Control::new(
        t,
        "ink-clear",
        "Clear marks",
        format!("Clear all marks ({clear_key})"),
    )
    .sub();
    clear.width = CLEAR;

    bar.child(keep.view(
        labeled_face(t, tick_box(t, v.keep), "Keep marks", true),
        send(Action::Keep { enabled: !v.keep }),
    ))
    .child(clear.view(
        labeled_face(
            t,
            icon(&icons::INK_CLEAR, ICON).color(t.text),
            "Clear",
            true,
        ),
        send(Action::Clear),
    ))
    .child(drop_button(ink, t, true))
}

fn close_picker(s: &mut AppState) {
    if let Some(ink) = &mut s.ink_session {
        ink.delay_open = false;
        ink.delay_left = None;
    }
}

fn controls(group: Group, ink: &InkSession, v: &View, t: &Theme, sub_open: bool) -> Vec<El> {
    let standalone = ink.live.standalone();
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
        Group::Area => {
            let window_picked = ink.live.board().window_picked();
            let area_picked = v.has_region && !window_picked;
            let screen_active =
                !v.has_region && !matches!(v.tool, Some(Tool::Region | Tool::Window));
            let what = if v.auto_mode {
                "for automatic screenshots"
            } else {
                "to capture"
            };

            let mut screen_ctrl = Control::new(
                t,
                "ink-screen",
                "Screen",
                "Capture the whole screen (clears any locked area or window)",
            )
            .on(t, screen_active);
            screen_ctrl.width = SCREEN;
            let screen_btn = screen_ctrl.view(
                labeled_face(
                    t,
                    icon(&icons::MONITOR, 16.0).color(if screen_active {
                        t.accent
                    } else {
                        t.text
                    }),
                    "Screen",
                    true,
                ),
                |s: &mut AppState, tx: &mut Tx| {
                    ink::perform(s, None, Action::ClearRegion, tx);
                    if s.ink_session.as_ref().is_some_and(|i| {
                        matches!(i.live.board().tool, Some(Tool::Region | Tool::Window))
                    }) {
                        ink::perform(s, None, Action::Drop, tx);
                    }
                },
            );

            let win_on = window_picked || v.tool == Some(Tool::Window);
            let mut win_ctrl = Control::new(
                t,
                "ink-window",
                "Window",
                format!("Pick a window {what}; click Screen or × to reset"),
            )
            .on(t, win_on);
            win_ctrl.width = WINDOW;
            let win_btn = win_ctrl.view(
                labeled_face(
                    t,
                    icon(&icons::INK_WINDOW, ICON).color(if win_on { t.accent } else { t.text }),
                    "Window",
                    true,
                ),
                send(Action::Tool { tool: Tool::Window }),
            );

            let area_on = area_picked || v.tool == Some(Tool::Region);
            let mut area_ctrl = Control::new(
                t,
                "ink-region",
                "Area",
                if v.auto_mode {
                    format!("Drag an area {what}; click Screen or × to reset")
                } else {
                    "Drag an area to capture immediately & lock for repeat Snap steps (hold Shift to frame only)".to_owned()
                },
            )
            .on(t, area_on);
            area_ctrl.width = AREA;
            let area_btn = area_ctrl.view(
                labeled_face(
                    t,
                    icon(&icons::INK_SNAP, ICON).color(if area_on { t.accent } else { t.text }),
                    "Area",
                    true,
                ),
                send(Action::Tool { tool: Tool::Region }),
            );

            vec![screen_btn, win_btn, area_btn]
        }
        Group::AutoControls => {
            let mut out = vec![delay_chip(v, t), el().w(4.0), auto_hold_chip(ink, t)];
            if standalone && !sub_open {
                out.push(drop_button(ink, t, false));
            }
            out
        }
        Group::Finish => {
            let counting = v.countdown_ms > 0;
            let mut delay3 = Control::new(
                t,
                "ink-3s",
                "3s delay",
                "Wait 3 seconds before taking the screenshot",
            )
            .on(t, ink.delayed_snap);
            delay3.width = DELAYED_3S;
            let delay3_btn = delay3.view(
                row().center().child(
                    text("3s")
                        .font(font(12.0, if ink.delayed_snap { 700.0 } else { 500.0 }))
                        .color(if ink.delayed_snap { t.accent } else { t.text }),
                ),
                |s: &mut AppState, _: &mut Tx| {
                    if let Some(ink) = &mut s.ink_session {
                        ink.delayed_snap = !ink.delayed_snap;
                    }
                },
            );

            let snap_label = if counting {
                format!("{:.0}s ×", (v.countdown_ms as f32 / 1000.0).ceil())
            } else {
                "Snap".to_owned()
            };
            let mut snap = Control::new(
                t,
                "ink-snap-now",
                "Take screenshot",
                if counting {
                    "Cancel screenshot countdown"
                } else {
                    "Take screenshot of the selected target (Enter while drawing)"
                },
            );
            snap.width = SNAP_BTN;
            snap.fill = if counting {
                [t.amber, t.amber]
            } else {
                [t.accent, t.accent_soft]
            };
            let snap_btn = snap.view(
                row()
                    .center()
                    .gap(5.0)
                    .child(
                        icon(
                            if counting {
                                &icons::CLOCK
                            } else {
                                &icons::CAMERA
                            },
                            15.0,
                        )
                        .color(Color::WHITE),
                    )
                    .child(
                        text(snap_label)
                            .font(font(12.0, 650.0))
                            .color(Color::WHITE)
                            .max_lines(1),
                    ),
                |s: &mut AppState, tx: &mut Tx| {
                    let counting = s
                        .ink_session
                        .as_ref()
                        .is_some_and(|i| i.live.view(None).countdown_ms > 0);
                    if counting {
                        ink::cancel_shot(s, tx);
                        ink::cancel_countdown(s);
                    } else if s.ink_session.as_ref().is_some_and(|i| i.delayed_snap) {
                        ink::snap_delayed(s, tx);
                    } else {
                        ink::perform(s, None, Action::Capture, tx);
                    }
                },
            );

            let mut out = vec![delay3_btn, el().w(4.0), snap_btn];
            if standalone && !sub_open {
                out.push(el().w(4.0));
                out.push(drop_button(ink, t, false));
            }
            out
        }
    }
}

fn tool_button(b: &'static ToolButton, v: &View, t: &Theme) -> El {
    let on = v.tool == Some(b.tool);
    let ink_col = if b.tool == Tool::Redact {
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
        control.fill = [ink_col.alpha(34.0 / 255.0), ink_col.alpha(46.0 / 255.0)];
    }
    control
        .view(
            face(b.icon, if on { ink_col } else { t.text }),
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

fn drop_button(ink: &InkSession, t: &Theme, sub: bool) -> El {
    let can_drop = ink.live.board().can_drop();
    let (name, tip, enabled) = if can_drop {
        (
            "Put down tool",
            "Put the tool down and return to the desktop (Esc or Right-click)",
            true,
        )
    } else if ink.live.standalone() {
        ("Close drawing bar", "Close the drawing bar", true)
    } else {
        (
            "Put down tool",
            "No tool is selected. Pause or Done on the walkthrough column manages the recording.",
            false,
        )
    };
    let mut ctrl = Control::new(t, "ink-drop", name, tip).enabled(enabled);
    if sub {
        ctrl = ctrl.sub();
    }
    ctrl.view(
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

fn color_button(index: usize, v: &View, t: &Theme) -> El {
    let on = v.color == index;
    let ring = |alpha: f32| t.text.alpha(alpha);
    let mut face = el()
        .size(22.0, 22.0)
        .radius(11.0)
        .center()
        .border(2.0, if on { ring(1.0) } else { Color::TRANSPARENT })
        .child(
            el().size(15.0, 15.0)
                .radius(7.5)
                .fill(swatch(index))
                .border(1.0, Color::BLACK.alpha(60.0 / 255.0)),
        );
    if !on {
        face = face.group_border(ring(0.35));
    }
    el().key(format!("ink-color-{index}"))
        .role("radio")
        .label(SWATCHES[index].name)
        .checked(on)
        .help(format!("{} ({})", SWATCHES[index].name, index + 1))
        .size(SWATCH, SUB_BUTTON)
        .shrink_by(0.0)
        .center()
        .focusable(true)
        .cursor(Cursor::Pointer)
        .hover_group()
        .on_press(send(Action::Color { index }))
        .child(face)
}

fn redact_styles(v: &View, t: &Theme) -> El {
    let mut track = row()
        .key("ink-redact-styles")
        .role("radiogroup")
        .label("Redaction style")
        .h(27.0)
        .mx(4.0)
        .shrink_by(0.0)
        .center_y()
        .radius(7.0)
        .fill(wash(t, 14))
        .border(1.0, t.pill_border);
    for (style, name, width, tip) in STYLES {
        let on = v.redact_style == style;
        let ink_col = if on { t.accent } else { t.text.alpha(0.78) };
        let mut face = row()
            .size(width - 5.0, 23.0)
            .radius(5.5)
            .center()
            .fill(if on { wash(t, 36) } else { Color::TRANSPARENT })
            .child(
                text(name)
                    .font(font(12.0, 500.0))
                    .color(ink_col)
                    .max_lines(1),
            );
        if !on {
            face = face.group_fill(wash(t, 20));
        }
        track = track.child(
            el().key(format!("ink-redact-{}", name.to_lowercase()))
                .role("radio")
                .label(name)
                .checked(on)
                .help(tip)
                .size(width, 27.0)
                .shrink_by(0.0)
                .center()
                .focusable(true)
                .cursor(Cursor::Pointer)
                .hover_group()
                .on_press(send(Action::RedactStyle { style }))
                .child(face),
        );
    }
    track
}

fn next_quick_delay(current: u16) -> u16 {
    QUICK_DELAY_CYCLE
        .iter()
        .position(|&s| s == current)
        .map_or(0, |idx| {
            QUICK_DELAY_CYCLE[(idx + 1) % QUICK_DELAY_CYCLE.len()]
        })
}

/// Click-to-cycle delay chip (`Instant -> 1s -> 2s -> 3s`), with right-click opening the full picker.
fn delay_chip(v: &View, t: &Theme) -> El {
    let counting = v.countdown_ms > 0;
    let ink_col = if counting || v.delay > 0 {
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
        let shape = Shape::new().stroke(round(1.0), 1.6, if counting { rail } else { ink_col });
        if counting {
            shape.stroke(round(left), 1.8, ink_col)
        } else {
            shape
                .line([9.0, 4.0], [9.0, 9.0], 1.8, LineCap::Round, ink_col)
                .line([9.0, 9.0], [12.0, 11.0], 1.8, LineCap::Round, ink_col)
        }
        .view_box(18.0, 18.0)
    })
    .size(18.0, 18.0)
    .shrink_by(0.0)
    .a11y_hidden();
    let label = if counting {
        format!("Snap {:.1}s", v.countdown_ms as f32 / 1000.0)
    } else if v.delay > 0 {
        format!("Delay · {}s", v.delay)
    } else {
        "Instant".to_owned()
    };
    let current_delay = v.delay;
    let mut chip = row()
        .key("ink-delay")
        .role("button")
        .label(if v.delay > 0 {
            format!("Capture delay: {} seconds", v.delay)
        } else {
            "Capture delay: instant".to_owned()
        })
        .help("Click to cycle Instant / 1s / 2s / 3s · Right-click for 5s / 10s · Esc cancels a pending shot")
        .size(DELAY_CHIP, BUTTON)
        .shrink_by(0.0)
        .pl(9.0)
        .pr(4.0)
        .center_y()
        .gap(6.0)
        .radius(9.0)
        .fill(if counting { t.tint } else { t.surface })
        .hover_fill(if counting { t.tint } else { t.hover })
        .border(
            1.0,
            if counting {
                t.accent.alpha(0.45)
            } else {
                t.border
            },
        )
        .focusable(true)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            let next = next_quick_delay(current_delay);
            close_picker(s);
            ink::perform(s, None, Action::Delay { seconds: next }, tx);
        })
        .on_secondary_press(|s: &mut AppState, _, _: &mut Tx| {
            if let Some(ink) = &mut s.ink_session {
                ink.delay_open = !ink.delay_open;
                ink.delay_left = None;
            }
        })
        .child(clock)
        .child(
            text(label)
                .font(font(12.0, 500.0))
                .color(t.text)
                .max_lines(1)
                .grow(1.0),
        );
    if counting {
        chip = chip.child(
            el().key("ink-delay-cancel")
                .role("button")
                .label("Cancel this screenshot")
                .size(24.0, BUTTON)
                .center()
                .cursor(Cursor::Pointer)
                .on_press(ink::cancel_shot)
                .child(icon(&icons::INK_DROP, 14.0).color(ink_col)),
        );
    }
    chip
}

/// Live toggle to pause automatic click-triggered screenshots without pausing voice narration.
fn auto_hold_chip(ink: &InkSession, t: &Theme) -> El {
    let held = ink.live.auto_held();
    let dot = if held { t.amber } else { t.green };
    let label = if held { "Held" } else { "Auto" };
    row()
        .key("ink-auto-hold")
        .role("switch")
        .label(if held {
            "Auto click-capture held"
        } else {
            "Auto click-capture active"
        })
        .checked(!held)
        .help(if held {
            "Click-capture is paused while your microphone keeps recording. Click to resume auto-capture."
        } else {
            "Temporarily hold automatic click-captures while navigating menus (microphone stays live)."
        })
        .size(AUTO_HOLD_CHIP, BUTTON)
        .shrink_by(0.0)
        .px(10.0)
        .center()
        .gap(6.0)
        .radius(9.0)
        .fill(if held { t.amber_wash } else { t.green_wash })
        .hover_brightness(1.08)
        .border(
            1.0,
            if held {
                t.amber.alpha(0.55)
            } else {
                t.green.alpha(0.5)
            },
        )
        .focusable(true)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if let Some(ink) = &s.ink_session {
                ink.live.set_auto_held(!held);
                tx.wake_after(std::time::Duration::ZERO);
            }
        })
        .child(el().size(7.0, 7.0).radius(3.5).fill(dot))
        .child(
            text(label)
                .font(font(12.0, 620.0))
                .color(if held { t.amber_text } else { t.green_text })
                .max_lines(1),
        )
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
    fn compact_bar_fits_single_row_on_scaled_displays_and_wraps_on_narrow_screens() {
        let [aw, ah] = bar_size(true, 1280.0);
        let [mw, mh] = bar_size(false, 1280.0);
        assert!(aw < 800.0 && ah == 46.0, "auto bar {aw}x{ah}");
        assert!(mw < 850.0 && mh == 46.0, "manual bar {mw}x{mh}");
        for auto in [true, false] {
            let [w, h] = bar_size(auto, 500.0);
            assert!(w <= 500.0, "{w} on 500");
            assert!(h > 46.0);
            assert_eq!(
                rows(auto, false, false, 500.0).concat(),
                rows(auto, false, false, 1904.0).concat()
            );
        }
        // Holding a drawing tool opens the contextual sub-row and grows window height.
        let idle = window_size(false, 1280.0, None, false, false);
        let with_box = window_size(false, 1280.0, Some(Tool::Box), false, false);
        assert!(with_box[1] > idle[1]);
    }

    #[test]
    fn quick_delay_cycles_common_values() {
        assert_eq!(next_quick_delay(0), 1);
        assert_eq!(next_quick_delay(1), 2);
        assert_eq!(next_quick_delay(2), 3);
        assert_eq!(next_quick_delay(3), 0);
        assert_eq!(next_quick_delay(10), 0);
    }
}
