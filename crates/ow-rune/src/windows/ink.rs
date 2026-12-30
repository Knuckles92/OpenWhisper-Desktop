//! Fullscreen Transparent Live Ink Drawing Overlay (`LiveDrawingWindow.tsx` parity):
//! lets the user draw live arrows, boxes, ellipses, pen/highlighter marks, numbered steps,
//! text callouts, redaction masks, and capture regions directly over their desktop during a
//! narrated Walkthrough at 60+ fps on GPU.

use crate::app_models::{InkToolMode, SnapDestination, SnapMark, SnapTool, snap_color};
use crate::icons;
use crate::media::make_demo_screenshot;
use crate::state::{AppState, ToastTone};
use crate::theme::{Theme, font, theme};
use crate::widgets::{badge, icon_button, pill_button};
use rune::{
    Color, Cx, Drag, El, Icon, Phase, Shape, SharedWindowSpec, Tx, WindowOptions, canvas_with, el,
    icon, row, text,
};

pub fn open(s: &mut AppState, tx: &mut Tx) {
    if rune::is_headless() || s.ink_window.is_some() {
        return;
    }
    let displays = rune::displays();
    let (pos, size) = displays
        .iter()
        .find(|d| d.primary)
        .or(displays.first())
        .map(|d| {
            (
                d.position,
                (
                    (d.size.0 as f64 / d.scale) as f32,
                    (d.size.1 as f64 / d.scale) as f32,
                ),
            )
        })
        .unwrap_or(((0, 0), (1280.0, 800.0)));

    let options = WindowOptions::default()
        .transparent(true)
        .borderless(true)
        .always_on_top(true)
        .resizable(false)
        .position(pos)
        .linux(|l| l.skip_taskbar(true))
        .windows(|w| w.tool_window(true));

    let handle = tx.open_shared_window(
        SharedWindowSpec::new("ink", "OpenWhisper Live Ink", size, window_view)
            .options(options)
            .poll(crate::poll)
            .open_inactive(),
    );
    s.ink_window = Some(handle);
}

pub fn close(s: &mut AppState) {
    if let Some(w) = s.ink_window.take() {
        w.close();
    }
}

fn window_view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let dark = s.dark_override.unwrap_or_else(|| cx.system_dark());
    let t = theme(dark);
    ink_surface(s, &t, cx.window_size().into())
}

fn tool_icon(tool: SnapTool) -> &'static Icon {
    match tool {
        SnapTool::Arrow => &icons::ARROW_UP_RIGHT,
        SnapTool::Box => &icons::BOX_OUTLINE,
        SnapTool::Ellipse => &icons::CIRCLE,
        SnapTool::Pen => &icons::EDIT,
        SnapTool::Highlight => &icons::HIGHLIGHTER,
        SnapTool::Text => &icons::TYPE_TEXT,
        SnapTool::Step => &icons::HASH,
        SnapTool::Redact => &icons::EYE_OFF,
    }
}

/// Reusable Live Ink overlay canvas + floating top toolbar (runs transparent fullscreen on
/// desktop and renders over a sample backdrop in headless verification scenes).
#[must_use]
pub fn ink_surface(s: &AppState, t: &Theme, [vw, vh]: [f32; 2]) -> El {
    let Some(ink) = &s.ink_session else {
        return el().key("ink-empty");
    };

    let cw = vw.max(320.0);
    let ch = vh.max(240.0);
    let marks = ink.marks.clone();
    let draft = ink.draft.clone();
    let region = ink.region_rect;

    let drawing_layer = canvas_with(move |_, _| {
        let mut sh = Shape::new();
        if let Some([rx, ry, rw, rh]) = region {
            let x = rx * cw;
            let y = ry * ch;
            let w = rw * cw;
            let h = rh * ch;
            sh = sh
                .rounded_rect([x, y, w, h], 4.0, Color::srgb_u8(67, 153, 255).alpha(0.08))
                .stroke(
                    vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h], [x, y]],
                    2.0,
                    Color::srgb_u8(89, 175, 255),
                );
        }
        for m in &marks {
            sh = m.paint_shape(sh, cw, ch);
        }
        if let Some(d) = &draft {
            sh = d.paint_shape(sh, cw, ch);
        }
        sh.view_box(cw, ch)
    })
    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
    .a11y_hidden();

    let mut labels = el()
        .key("ink-labels")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    for m in ink.marks.iter().chain(ink.draft.iter()) {
        let x = m.start[0] * cw;
        let y = m.start[1] * ch;
        if m.tool == SnapTool::Step {
            labels = labels.child(
                el().pin(Some(x - 12.0), Some(y - 10.0), None, None)
                    .size(24.0, 20.0)
                    .center()
                    .child(
                        text(format!("{}", m.step_num))
                            .font(font(13.0, 750.0))
                            .color(Color::WHITE),
                    ),
            );
        } else if m.tool == SnapTool::Text && !m.text.is_empty() {
            labels = labels.child(
                el().pin(Some(x + 8.0), Some(y + 5.0), None, None).child(
                    text(m.text.clone())
                        .font(font(13.0, 650.0))
                        .color(Color::srgb_u8(16, 17, 20)),
                ),
            );
        }
    }

    let hit_surface = el()
        .key("ink-hit")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_drag(|s: &mut AppState, d: &mut Drag, _tx: &mut Tx| {
            let Some(ink) = &mut s.ink_session else {
                return;
            };
            let Some(mode) = ink.tool else {
                return;
            };
            let w = d.w.max(1.0);
            let h = d.h.max(1.0);
            let nx = (d.x / w).clamp(0.0, 1.0);
            let ny = (d.y / h).clamp(0.0, 1.0);
            let sx = (d.start_x / w).clamp(0.0, 1.0);
            let sy = (d.start_y / h).clamp(0.0, 1.0);

            match mode {
                InkToolMode::Region => {
                    if matches!(d.phase, Phase::Down | Phase::Move) {
                        ink.region_rect = Some([
                            sx.min(nx),
                            sy.min(ny),
                            (nx - sx).abs().max(0.02),
                            (ny - sy).abs().max(0.02),
                        ]);
                    }
                }
                InkToolMode::Window => {}
                InkToolMode::Draw(tool) => match d.phase {
                    Phase::Down => {
                        let id = ink.next_id;
                        ink.next_id += 1;
                        let step_num = if tool == SnapTool::Step {
                            let n = ink.next_step;
                            ink.next_step += 1;
                            n
                        } else {
                            0
                        };
                        ink.draft = Some(SnapMark {
                            id,
                            tool,
                            color_idx: ink.color_idx,
                            stroke_width: 4.0,
                            start: [nx, ny],
                            end: [nx, ny],
                            points: vec![[nx, ny]],
                            step_num,
                            text: if tool == SnapTool::Text {
                                ink.callout_input.text.clone()
                            } else {
                                String::new()
                            },
                            infill: ink.infill,
                            redact_style: ink.redact_style.clone(),
                        });
                    }
                    Phase::Move => {
                        if let Some(m) = &mut ink.draft {
                            m.end =
                                SnapMark::constrain(m.tool, m.start, [nx, ny], d.press_mods.shift);
                            if matches!(m.tool, SnapTool::Pen | SnapTool::Highlight) {
                                m.points.push([nx, ny]);
                            }
                        }
                    }
                    Phase::Up => {
                        if let Some(m) = ink.draft.take()
                            && !d.cancelled()
                        {
                            ink.marks.push(m);
                            ink.redo.clear();
                        }
                    }
                },
            }
        });

    let toolbar = ink_toolbar(s, t);

    el().key("ink-root")
        .w_full()
        .h_full()
        .child(drawing_layer)
        .child(labels)
        .child(hit_surface)
        .child(toolbar)
}

fn ink_toolbar(s: &AppState, t: &Theme) -> El {
    let Some(ink) = &s.ink_session else {
        return el();
    };
    let mut tool_btns = row().gap(3.0).center_y();
    for tool in SnapTool::ALL {
        let on = ink.tool == Some(InkToolMode::Draw(tool));
        tool_btns = tool_btns.child(
            el().key(format!("ink-tool-{}", tool.shortcut()))
                .role("radio")
                .label(format!("{} ({})", tool.label(), tool.shortcut()))
                .checked(on)
                .focusable(true)
                .size(30.0, 30.0)
                .radius(8.0)
                .center()
                .fill(if on { t.accent } else { Color::TRANSPARENT })
                .hover_fill(if on { t.accent } else { t.hover })
                .on_press(move |s: &mut AppState| {
                    if let Some(i) = &mut s.ink_session {
                        i.tool = Some(InkToolMode::Draw(tool));
                    }
                })
                .child(icon(tool_icon(tool), 14.0).color(if on { Color::WHITE } else { t.text })),
        );
    }

    let mut swatches = row().gap(5.0).center_y();
    for idx in 0..4 {
        let on = ink.color_idx == idx;
        swatches = swatches.child(
            el().key(format!("ink-col-{idx}"))
                .role("radio")
                .label(format!("Ink color {}", idx + 1))
                .checked(on)
                .focusable(true)
                .size(18.0, 18.0)
                .radius(9.0)
                .fill(snap_color(idx))
                .border(
                    if on { 2.0 } else { 1.0 },
                    if on { Color::WHITE } else { t.border_strong },
                )
                .on_press(move |s: &mut AppState| {
                    if let Some(i) = &mut s.ink_session {
                        i.color_idx = idx;
                    }
                }),
        );
    }

    let wt_id = ink.walkthrough_id.clone();
    let mut bar = row()
        .px(12.0)
        .py(7.0)
        .gap(8.0)
        .center_y()
        .radius(14.0)
        .fill(t.pill)
        .border(1.0, t.pill_border)
        .shadow(12.0, 32.0, t.shadow)
        .child(tool_btns)
        .child(el().w(1.0).h(20.0).fill(t.border_strong))
        .child(swatches)
        .child(el().w(1.0).h(20.0).fill(t.border_strong))
        .child(
            icon_button(
                t,
                "ink-infill",
                "Infill",
                &icons::PAINT_BUCKET,
                if ink.infill { t.accent_soft } else { t.muted },
                28.0,
            )
            .on_press(|s: &mut AppState| {
                if let Some(i) = &mut s.ink_session {
                    i.infill = !i.infill;
                }
            }),
        )
        .child(
            icon_button(
                t,
                "ink-snap-edges",
                "Snap to edges",
                &icons::MAGNET,
                if ink.snap_edges {
                    t.accent_soft
                } else {
                    t.muted
                },
                28.0,
            )
            .on_press(|s: &mut AppState| {
                if let Some(i) = &mut s.ink_session {
                    i.snap_edges = !i.snap_edges;
                }
            }),
        )
        .child(
            pill_button(
                t,
                "ink-region",
                "Region",
                Some(&icons::SCAN),
                ink.tool == Some(InkToolMode::Region),
            )
            .on_press(|s: &mut AppState| {
                if let Some(i) = &mut s.ink_session {
                    i.tool = Some(InkToolMode::Region);
                }
            }),
        )
        .child(
            pill_button(t, "ink-keep", "Keep", Some(&icons::PIN), ink.keep_marks).on_press(
                |s: &mut AppState| {
                    if let Some(i) = &mut s.ink_session {
                        i.keep_marks = !i.keep_marks;
                    }
                },
            ),
        )
        .child(
            icon_button(
                t,
                "ink-undo",
                "Undo",
                &icons::UNDO,
                if ink.marks.is_empty() {
                    t.faint
                } else {
                    t.text
                },
                28.0,
            )
            .on_press(|s: &mut AppState| {
                if let Some(i) = &mut s.ink_session
                    && let Some(m) = i.marks.pop()
                {
                    i.redo.push(m);
                }
            }),
        )
        .child(
            icon_button(
                t,
                "ink-clear",
                "Clear marks",
                &icons::ERASER,
                t.red_text,
                28.0,
            )
            .on_press(|s: &mut AppState| {
                if let Some(i) = &mut s.ink_session {
                    i.marks.clear();
                    i.redo.clear();
                    i.region_rect = None;
                }
            }),
        );

    if ink.countdown_secs > 0.0 {
        bar = bar.child(badge(
            format!("{}s", ink.countdown_secs.ceil() as u32),
            t.amber_text,
            t.amber_wash,
        ));
    }

    bar = bar
        .child(
            pill_button(t, "ink-snap-now", "Snap", Some(&icons::CAMERA), true).on_press(
                move |s: &mut AppState, tx: &mut Tx| {
                    let keep = s.ink_session.as_ref().is_some_and(|i| i.keep_marks);
                    if let Some(b) = s.backend.clone() {
                        b.capture_snap_frame(
                            SnapDestination::WalkthroughShot {
                                walkthrough_id: wt_id.clone(),
                                shot_id: None,
                            },
                            false,
                        );
                    } else {
                        let mut surf = crate::media::RgbaSurface::from_cached(
                            &make_demo_screenshot(1, 960, 600),
                        );
                        if let Some(i) = &s.ink_session {
                            for m in &i.marks {
                                m.rasterize(&mut surf);
                            }
                        }
                        s.media.insert("shot-ink", surf.into_cached());
                        s.toast("Snapped live ink drawing", ToastTone::Success, tx);
                    }
                    if !keep && let Some(i) = &mut s.ink_session {
                        i.marks.clear();
                    }
                },
            ),
        )
        .child(
            icon_button(
                t,
                "ink-close",
                "Close Live Ink (Esc)",
                &icons::X,
                t.muted,
                28.0,
            )
            .on_press(|s: &mut AppState| {
                s.ink_session = None;
                close(s);
            }),
        );

    row()
        .key("ink-toolbar-wrap")
        .pin(Some(0.0), Some(16.0), Some(0.0), None)
        .justify_center()
        .child(bar)
}
