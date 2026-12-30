//! Fullscreen Snap Region Picker & GPU Screenshot Markup Canvas (`SnapPicker` + `SnapCanvas`),
//! supporting drag-to-select, magnetic edge snapping, all 8 markup tools (Arrow, Box, Ellipse,
//! Pen, Highlight, Text, Step #, Redact with blackout/pixelate/blur), Undo/Redo, and real RGBA
//! PNG compositing back into Walkthrough shots, Meeting screenshots, or the clipboard.

use crate::app_models::{SNAP_PALETTE_RGBA, SnapDestination, SnapMark, SnapTool, snap_color};
use crate::icons;
use crate::state::{AppState, ToastTone};
use crate::theme::{Theme, font, theme};
use crate::widgets::{badge, icon_button, pill_button, single_line_input};
use rune::{
    Color, Cx, Drag, El, Icon, Phase, Shape, SharedWindowSpec, SurfaceFit, Tx, WindowOptions,
    canvas_with, el, icon, row, text,
};

pub fn open(s: &mut AppState, tx: &mut Tx) {
    if rune::is_headless() || s.snap_window.is_some() {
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
        SharedWindowSpec::new("snap", "OpenWhisper Snap", size, window_view)
            .options(options)
            .poll(crate::poll),
    );
    s.snap_window = Some(handle);
}

pub fn close(s: &mut AppState) {
    if let Some(w) = s.snap_window.take() {
        w.close();
    }
}

fn window_view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let dark = s.dark_override.unwrap_or_else(|| cx.system_dark());
    let t = theme(dark);
    snap_surface(s, &t, cx.window_size().into())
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

fn snap_edge(v: f32, snapping: bool) -> f32 {
    if !snapping {
        return v.clamp(0.0, 1.0);
    }
    for guide in [0.0_f32, 0.04, 0.5, 0.96, 1.0] {
        if (v - guide).abs() < 0.015 {
            return guide;
        }
    }
    v.clamp(0.0, 1.0)
}

/// Reusable Snap Picker & GPU Markup Canvas (runs fullscreen in the native `snap` window and
/// embeds seamlessly in headless verification scenes).
#[must_use]
pub fn snap_surface(s: &AppState, t: &Theme, [vw, vh]: [f32; 2]) -> El {
    let Some(snap) = &s.snap_session else {
        return el().key("snap-empty");
    };

    let editing = snap.editing_markup;
    let sel = snap.selection;
    let px_w = (sel[2] * snap.frame.width as f32).round() as u32;
    let px_h = (sel[3] * snap.frame.height as f32).round() as u32;

    // Cloned visual data for GPU Shape paint
    let marks = snap.marks.clone();
    let draft = snap.draft.clone();
    let has_sel = snap.has_selection;
    let canvas_w = vw.max(320.0);
    let canvas_h = vh.max(240.0);

    // Background frozen screenshot texture
    let backdrop = el()
        .key("snap-backdrop")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .pixels_fit(&snap.frame.pixels, SurfaceFit::Stretch);

    // GPU overlay layer: selection dim mask + corner grips OR vector annotations
    let vector_layer = canvas_with(move |_, _| {
        let mut sh = Shape::new();
        if !editing {
            let sx = sel[0] * canvas_w;
            let sy = sel[1] * canvas_h;
            let sw = sel[2] * canvas_w;
            let sh_h = sel[3] * canvas_h;
            let dim = Color::BLACK.alpha(0.46);
            if has_sel {
                sh = sh
                    .rect([0.0, 0.0, canvas_w, sy], dim)
                    .rect(
                        [0.0, sy + sh_h, canvas_w, (canvas_h - sy - sh_h).max(0.0)],
                        dim,
                    )
                    .rect([0.0, sy, sx, sh_h], dim)
                    .rect([sx + sw, sy, (canvas_w - sx - sw).max(0.0), sh_h], dim)
                    .stroke(
                        vec![
                            [sx, sy],
                            [sx + sw, sy],
                            [sx + sw, sy + sh_h],
                            [sx, sy + sh_h],
                            [sx, sy],
                        ],
                        2.0,
                        Color::srgb_u8(64, 156, 255),
                    );
                // 8 corner & edge resize handles
                for [gx, gy] in [
                    [sx, sy],
                    [sx + sw * 0.5, sy],
                    [sx + sw, sy],
                    [sx + sw, sy + sh_h * 0.5],
                    [sx + sw, sy + sh_h],
                    [sx + sw * 0.5, sy + sh_h],
                    [sx, sy + sh_h],
                    [sx, sy + sh_h * 0.5],
                ] {
                    sh = sh
                        .rounded_rect([gx - 5.5, gy - 5.5, 11.0, 11.0], 5.5, Color::WHITE)
                        .rounded_rect(
                            [gx - 4.0, gy - 4.0, 8.0, 8.0],
                            4.0,
                            Color::srgb_u8(10, 132, 255),
                        );
                }
            } else {
                sh = sh.rect([0.0, 0.0, canvas_w, canvas_h], Color::BLACK.alpha(0.28));
            }
        } else {
            for m in &marks {
                sh = m.paint_shape(sh, canvas_w, canvas_h);
            }
            if let Some(d) = &draft {
                sh = d.paint_shape(sh, canvas_w, canvas_h);
            }
        }
        sh.view_box(canvas_w, canvas_h)
    })
    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
    .a11y_hidden();

    // Step numbers & text callout labels layered crisply above the vector shapes
    let mut text_overlay = el()
        .key("snap-labels")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    if editing {
        for m in snap.marks.iter().chain(snap.draft.iter()) {
            let x = m.start[0] * canvas_w;
            let y = m.start[1] * canvas_h;
            match m.tool {
                SnapTool::Step => {
                    text_overlay = text_overlay.child(
                        el().pin(Some(x - 12.0), Some(y - 10.0), None, None)
                            .size(24.0, 20.0)
                            .center()
                            .child(
                                text(format!("{}", m.step_num))
                                    .font(font(13.0, 750.0))
                                    .color(Color::WHITE),
                            ),
                    );
                }
                SnapTool::Text if !m.text.is_empty() => {
                    text_overlay = text_overlay.child(
                        el().pin(Some(x + 8.0), Some(y + 5.0), None, None).child(
                            text(m.text.clone())
                                .font(font(13.0, 650.0))
                                .color(Color::srgb_u8(16, 17, 20)),
                        ),
                    );
                }
                _ => {}
            }
        }
    }

    // Interactive pointer capture layer (region drag OR vector annotation draw)
    let hit_layer = el()
        .key("snap-hit-surface")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_drag(|s: &mut AppState, d: &mut Drag, _tx: &mut Tx| {
            let Some(snap) = &mut s.snap_session else {
                return;
            };
            let w = d.w.max(1.0);
            let h = d.h.max(1.0);
            let nx = (d.x / w).clamp(0.0, 1.0);
            let ny = (d.y / h).clamp(0.0, 1.0);
            let sx = (d.start_x / w).clamp(0.0, 1.0);
            let sy = (d.start_y / h).clamp(0.0, 1.0);

            if !snap.editing_markup {
                let ax = snap_edge(sx, snap.snapping && !d.press_mods.alt);
                let ay = snap_edge(sy, snap.snapping && !d.press_mods.alt);
                let bx = snap_edge(nx, snap.snapping && !d.press_mods.alt);
                let by = snap_edge(ny, snap.snapping && !d.press_mods.alt);
                match d.phase {
                    Phase::Down | Phase::Move => {
                        snap.has_selection = true;
                        snap.selection = [
                            ax.min(bx),
                            ay.min(by),
                            (bx - ax).abs().max(0.01),
                            (by - ay).abs().max(0.01),
                        ];
                    }
                    Phase::Up => {
                        if d.cancelled() {
                            return;
                        }
                        if snap.selection[2] < 0.015 || snap.selection[3] < 0.015 {
                            snap.selection = [0.0, 0.0, 1.0, 1.0];
                        }
                    }
                }
                return;
            }

            // Markup drawing mode
            match d.phase {
                Phase::Down => {
                    let id = snap.next_id;
                    snap.next_id += 1;
                    let step_num = if snap.tool == SnapTool::Step {
                        let n = snap.next_step;
                        snap.next_step += 1;
                        n
                    } else {
                        0
                    };
                    let text_val = if snap.tool == SnapTool::Text {
                        let v = snap.callout_input.text.trim();
                        if v.is_empty() {
                            "Note".to_string()
                        } else {
                            v.to_string()
                        }
                    } else {
                        String::new()
                    };
                    snap.draft = Some(SnapMark {
                        id,
                        tool: snap.tool,
                        color_idx: snap.color_idx,
                        stroke_width: 3.5,
                        start: [nx, ny],
                        end: [nx, ny],
                        points: vec![[nx, ny]],
                        step_num,
                        text: text_val,
                        infill: snap.infill,
                        redact_style: snap.redact_style.clone(),
                    });
                }
                Phase::Move => {
                    if let Some(m) = &mut snap.draft {
                        let constrained =
                            SnapMark::constrain(m.tool, m.start, [nx, ny], d.press_mods.shift);
                        m.end = constrained;
                        if matches!(m.tool, SnapTool::Pen | SnapTool::Highlight) {
                            m.points.push([nx, ny]);
                        }
                    }
                }
                Phase::Up => {
                    if let Some(m) = snap.draft.take()
                        && !d.cancelled()
                    {
                        snap.marks.push(m);
                        snap.redo.clear();
                    }
                }
            }
        });

    let top_banner = if !editing {
        row()
            .key("snap-picker-hint")
            .pin(Some(0.0), Some(18.0), Some(0.0), None)
            .justify_center()
            .child(
                row()
                    .px(14.0)
                    .h(38.0)
                    .gap(10.0)
                    .center_y()
                    .radius(19.0)
                    .fill(t.pill)
                    .border(1.0, t.pill_border)
                    .shadow(10.0, 28.0, t.shadow)
                    .child(icon(&icons::CROP, 15.0).color(t.accent_soft))
                    .child(
                        text("Drag to select a capture region · Press Enter to keep or Esc to cancel")
                            .font(font(12.5, 550.0))
                            .color(t.text),
                    )
                    .child(badge(format!("{px_w} × {px_h} px"), t.accent_soft, t.tint)),
            )
    } else {
        markup_toolbar(s, t)
    };

    let bottom_bar = row()
        .key("snap-bottom-bar")
        .pin(Some(0.0), None, Some(0.0), Some(20.0))
        .justify_center()
        .child(
            row()
                .px(12.0)
                .py(8.0)
                .gap(8.0)
                .center_y()
                .radius(14.0)
                .fill(t.pill)
                .border(1.0, t.pill_border)
                .shadow(12.0, 30.0, t.shadow)
                .child(if !editing {
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            pill_button(
                                t,
                                "snap-full",
                                "Full Screen",
                                Some(&icons::MONITOR),
                                false,
                            )
                            .on_press(|s: &mut AppState| {
                                if let Some(sn) = &mut s.snap_session {
                                    sn.has_selection = true;
                                    sn.selection = [0.0, 0.0, 1.0, 1.0];
                                }
                            }),
                        )
                        .child(
                            pill_button(
                                t,
                                "snap-edges",
                                "Snap Edges",
                                Some(&icons::MAGNET),
                                snap.snapping,
                            )
                            .on_press(|s: &mut AppState| {
                                if let Some(sn) = &mut s.snap_session {
                                    sn.snapping = !sn.snapping;
                                }
                            }),
                        )
                        .child(
                            pill_button(t, "snap-annotate", "Annotate", Some(&icons::EDIT), false)
                                .on_press(|s: &mut AppState| {
                                    if let Some(sn) = &mut s.snap_session {
                                        let cropped = sn.export_composited();
                                        sn.frame = cropped;
                                        sn.selection = [0.0, 0.0, 1.0, 1.0];
                                        sn.editing_markup = true;
                                    }
                                }),
                        )
                } else {
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(badge(
                            format!("{} mark(s)", snap.marks.len()),
                            t.muted,
                            t.field,
                        ))
                        .child(
                            pill_button(t, "snap-back-crop", "Region", Some(&icons::CROP), false)
                                .on_press(|s: &mut AppState| {
                                    if let Some(sn) = &mut s.snap_session {
                                        sn.editing_markup = false;
                                    }
                                }),
                        )
                })
                .child(
                    pill_button(
                        t,
                        "snap-save",
                        match &snap.destination {
                            SnapDestination::Standalone => "Copy Snapshot",
                            SnapDestination::WalkthroughShot { .. } => "Save Step",
                            SnapDestination::MeetingScreenshot { .. } => "Attach to Meeting",
                        },
                        Some(&icons::CHECK),
                        true,
                    )
                    .on_press(commit_snap_session),
                )
                .child(
                    icon_button(t, "snap-cancel", "Cancel (Esc)", &icons::X, t.muted, 32.0)
                        .on_press(|s: &mut AppState| {
                            s.snap_session = None;
                            close(s);
                        }),
                ),
        );

    el().key("snap-root")
        .w_full()
        .h_full()
        .fill(t.bg)
        .child(backdrop)
        .child(vector_layer)
        .child(text_overlay)
        .child(hit_layer)
        .child(top_banner)
        .child(bottom_bar)
}

fn markup_toolbar(s: &AppState, t: &Theme) -> El {
    let Some(snap) = &s.snap_session else {
        return el();
    };
    let mut tools = row().gap(3.0).center_y();
    for tool in SnapTool::ALL {
        let on = snap.tool == tool;
        tools = tools.child(
            el().key(format!("snap-tool-{}", tool.shortcut()))
                .role("radio")
                .label(format!("{} ({})", tool.label(), tool.shortcut()))
                .checked(on)
                .focusable(true)
                .size(32.0, 32.0)
                .radius(8.0)
                .center()
                .fill(if on { t.accent } else { Color::TRANSPARENT })
                .hover_fill(if on { t.accent } else { t.hover })
                .on_press(move |s: &mut AppState| {
                    if let Some(sn) = &mut s.snap_session {
                        sn.tool = tool;
                    }
                })
                .child(icon(tool_icon(tool), 15.0).color(if on { Color::WHITE } else { t.text })),
        );
    }

    let color_or_redact = if snap.tool == SnapTool::Redact {
        let mut r = row().gap(4.0).center_y();
        for style in ["blackout", "pixelate", "blur"] {
            let on = snap.redact_style == style;
            r = r.child(
                pill_button(
                    t,
                    format!("snap-redact-{style}"),
                    match style {
                        "pixelate" => "Pixelate",
                        "blur" => "Blur",
                        _ => "Blackout",
                    },
                    None,
                    on,
                )
                .on_press(move |s: &mut AppState| {
                    if let Some(sn) = &mut s.snap_session {
                        sn.redact_style = style.to_string();
                    }
                }),
            );
        }
        r
    } else {
        let mut swatches = row().gap(5.0).center_y();
        for idx in 0..SNAP_PALETTE_RGBA.len() {
            let on = snap.color_idx == idx;
            swatches = swatches.child(
                el().key(format!("snap-color-{idx}"))
                    .role("radio")
                    .label(format!("Color {}", idx + 1))
                    .checked(on)
                    .focusable(true)
                    .size(20.0, 20.0)
                    .radius(10.0)
                    .fill(snap_color(idx))
                    .border(
                        if on { 2.5 } else { 1.0 },
                        if on { Color::WHITE } else { t.border_strong },
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(sn) = &mut s.snap_session {
                            sn.color_idx = idx;
                        }
                    }),
            );
        }
        swatches
    };

    let mut bar = row()
        .px(12.0)
        .py(8.0)
        .gap(10.0)
        .center_y()
        .radius(14.0)
        .fill(t.pill)
        .border(1.0, t.pill_border)
        .shadow(12.0, 30.0, t.shadow)
        .child(tools)
        .child(el().w(1.0).h(22.0).fill(t.border_strong))
        .child(color_or_redact)
        .child(el().w(1.0).h(22.0).fill(t.border_strong))
        .child(
            pill_button(
                t,
                "snap-infill",
                "Infill",
                Some(&icons::PAINT_BUCKET),
                snap.infill,
            )
            .on_press(|s: &mut AppState| {
                if let Some(sn) = &mut s.snap_session {
                    sn.infill = !sn.infill;
                }
            }),
        )
        .child(
            icon_button(
                t,
                "snap-undo",
                "Undo",
                &icons::UNDO,
                if snap.marks.is_empty() {
                    t.faint
                } else {
                    t.text
                },
                30.0,
            )
            .on_press(|s: &mut AppState| {
                if let Some(sn) = &mut s.snap_session
                    && let Some(m) = sn.marks.pop()
                {
                    sn.redo.push(m);
                }
            }),
        )
        .child(
            icon_button(
                t,
                "snap-redo",
                "Redo",
                &icons::REDO,
                if snap.redo.is_empty() {
                    t.faint
                } else {
                    t.text
                },
                30.0,
            )
            .on_press(|s: &mut AppState| {
                if let Some(sn) = &mut s.snap_session
                    && let Some(m) = sn.redo.pop()
                {
                    sn.marks.push(m);
                }
            }),
        )
        .child(
            icon_button(
                t,
                "snap-clear",
                "Clear All",
                &icons::ERASER,
                t.red_text,
                30.0,
            )
            .on_press(|s: &mut AppState| {
                if let Some(sn) = &mut s.snap_session {
                    sn.marks.clear();
                    sn.redo.clear();
                }
            }),
        );

    if snap.tool == SnapTool::Text {
        bar = bar.child(el().w(140.0).child(single_line_input(
            t,
            "snap-callout-text",
            "Callout text…",
            &snap.callout_input,
            |s| {
                &mut s
                    .snap_session
                    .as_mut()
                    .expect("snap session open")
                    .callout_input
            },
        )));
    }

    row()
        .key("snap-markup-toolbar")
        .pin(Some(0.0), Some(16.0), Some(0.0), None)
        .justify_center()
        .child(bar)
}

fn commit_snap_session(s: &mut AppState, tx: &mut Tx) {
    let Some(snap) = s.snap_session.take() else {
        return;
    };
    let composited = snap.export_composited();
    let summary = snap.markup_summary();
    let png_url = composited.to_png_data_url();

    match snap.destination {
        SnapDestination::WalkthroughShot {
            walkthrough_id,
            shot_id: Some(shot_id),
        } => {
            s.media.insert(shot_id.clone(), composited);
            if let Some(b) = s.backend.clone() {
                match png_url {
                    Ok(url) => {
                        b.save_walkthrough_shot_markup(walkthrough_id, shot_id, url, summary)
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            } else {
                s.toast(
                    "Updated walkthrough screenshot markup",
                    ToastTone::Success,
                    tx,
                );
            }
        }
        SnapDestination::WalkthroughShot {
            walkthrough_id,
            shot_id: None,
        } => {
            if let Some(b) = s.backend.clone() {
                match png_url {
                    Ok(url) => b.capture_walkthrough_shot_from_png(walkthrough_id, url),
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            } else {
                s.media.insert("shot-new", composited);
                s.toast("Snapped new walkthrough step", ToastTone::Success, tx);
            }
        }
        SnapDestination::MeetingScreenshot { meeting_id } => {
            let key = format!("mtg-shot-{}", s.meeting_extra.screenshots.len() + 1);
            s.media.insert(key.clone(), composited);
            s.meeting_extra
                .screenshots
                .push((key, format!("Captured snapshot ({meeting_id})")));
            s.toast("Attached screenshot to meeting", ToastTone::Success, tx);
        }
        SnapDestination::Standalone => {
            if let Ok(url) = png_url {
                tx.copy(url);
            }
            s.toast("Snapshot copied", ToastTone::Success, tx);
        }
    }
    close(s);
}
