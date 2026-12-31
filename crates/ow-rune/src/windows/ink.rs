//! Fullscreen Transparent Live Ink Drawing Overlay (`LiveDrawingWindow.tsx` parity):
//! lets the user draw live arrows, boxes, ellipses, pen/highlighter marks, numbered steps,
//! text callouts, redaction masks (with real `live_redaction_backdrop` blur/pixelate preview),
//! Window & Region capture frames directly over their desktop during a narrated Walkthrough
//! at 60+ fps on GPU, syncing all tool preferences (`Keep`, `Infill`, `SnapEdges`, `RedactStyle`,
//! `Delay`) and composited captures (`capture_live_ink_snapshot`) directly with `AppController`.

use crate::app_models::{InkToolMode, SnapMark, SnapTool, snap_color};
use crate::icons;
use crate::media::make_demo_screenshot;
use crate::state::{AppState, ToastTone};
use crate::theme::{Theme, font};
use crate::widgets::{icon_button, pill_button, single_line_input};
use ow_core::settings::SnapRedactStyle;
use ow_walkthrough::live::Action as LiveDrawingAction;
use ow_walkthrough::snap::{PointF, Rect, snap_point};
use rune::{
    Color, Cx, Drag, El, Icon, Key, KeyEvent, Phase, Shape, SharedWindowSpec, SurfaceFit, Tx,
    WindowOptions, canvas_with, el, icon, row, text,
};

const DELAY_CYCLE: [u8; 6] = [0, 1, 2, 3, 5, 10];

pub fn open(s: &mut AppState, tx: &mut Tx) {
    if rune::is_headless() {
        return;
    }
    if s.ink_window.as_ref().is_some_and(|w| !w.is_closed())
        && s.ink_bar_window.as_ref().is_some_and(|w| !w.is_closed())
    {
        sync_click_through(s);
        return;
    }
    close(s);

    let displays = rune::displays();
    let (pos, size, scale) = displays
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
                d.scale,
            )
        })
        .unwrap_or(((0, 0), (1280.0, 800.0), 1.0));

    let click_through = s.ink_session.as_ref().is_none_or(|i| i.tool.is_none());
    let canvas_options = WindowOptions::default()
        .transparent(true)
        .borderless(true)
        .always_on_top(true)
        .resizable(false)
        .click_through(click_through)
        .position(pos)
        .linux(|l| l.skip_taskbar(true))
        .windows(|w| {
            w.tool_window(true)
                .skip_taskbar(true)
                .no_activate(true)
                .undecorated_shadow(false)
        });

    let canvas_handle = tx.open_shared_window(
        SharedWindowSpec::new("ink", "RustyWhisper Live Ink", size, canvas_window_view)
            .options(canvas_options)
            .poll(crate::poll)
            .on_key_capture(on_ink_key)
            .on_close(|s, _| {
                s.ink_window = None;
            })
            .open_inactive(),
    );
    let _ = canvas_handle.set_click_through(click_through);
    s.ink_click_through_active = click_through;
    s.ink_window = Some(canvas_handle);

    // Separate always-interactive floating top toolbar pill so the canvas can pass clicks
    // straight through to desktop apps whenever no drawing tool is armed (`live_windows.rs` parity).
    let bar_w = 880.0_f32.min(size.0 - 24.0).max(520.0);
    let bar_h = 64.0_f32;
    let bar_x = pos.0 + (((f64::from(size.0) - f64::from(bar_w)) * 0.5) * scale).round() as i32;
    let bar_y = pos.1 + (10.0 * scale).round() as i32;
    let bar_options = WindowOptions::default()
        .transparent(true)
        .borderless(true)
        .always_on_top(true)
        .resizable(false)
        .position((bar_x, bar_y))
        .linux(|l| l.skip_taskbar(true))
        .windows(|w| {
            w.tool_window(true)
                .skip_taskbar(true)
                .no_activate(true)
                .undecorated_shadow(false)
        });
    let bar_handle = tx.open_shared_window(
        SharedWindowSpec::new(
            "ink-bar",
            "RustyWhisper Live Ink Controls",
            (bar_w, bar_h),
            toolbar_window_view,
        )
        .options(bar_options)
        .poll(crate::poll)
        .on_key_capture(on_ink_key)
        .on_close(|s, _| {
            s.ink_bar_window = None;
        })
        .open_inactive(),
    );
    bar_handle.set_exclude_from_capture(true);
    s.ink_bar_window = Some(bar_handle);
}

fn trigger_ink_snap(s: &mut AppState, tx: &mut Tx) {
    if s.wt_deep.ink_busy {
        return;
    }
    let (wt_id, keep, region_rect, marks) = match &s.ink_session {
        Some(i) => (
            i.walkthrough_id.clone(),
            i.keep_marks,
            i.region_rect,
            i.marks.clone(),
        ),
        None => return,
    };
    if let Some(b) = s.backend.clone() {
        s.wt_deep.ink_busy = true;
        b.capture_live_ink_snapshot(
            wt_id,
            s.wt_deep.ink_display_bounds,
            region_rect,
            marks,
            keep,
        );
    } else {
        let mut surf = crate::media::RgbaSurface::from_cached(&make_demo_screenshot(1, 960, 600));
        for m in &marks {
            m.rasterize(&mut surf);
        }
        s.media.insert("shot-ink", surf.into_cached());
        s.toast("Snapped live ink drawing", ToastTone::Success, tx);
        if !keep && let Some(i) = &mut s.ink_session {
            i.marks.clear();
        }
    }
}

fn on_ink_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.ink_session.is_none() {
        return false;
    }
    let ctrl = ev.mods.ctrl || ev.mods.cmd;
    match &ev.key {
        Key::Escape => {
            if let Some(ink) = &mut s.ink_session
                && ink.tool.is_some()
            {
                ink.tool = None;
                sync_click_through(s);
                return true;
            }
            s.ink_session = None;
            close(s);
            return true;
        }
        Key::Enter if !tx.text_focused() => {
            trigger_ink_snap(s, tx);
            return true;
        }
        _ => {}
    }

    let key_ch = match &ev.key {
        Key::Command(c) => Some(c.to_ascii_lowercase()),
        Key::Text(t) if t.len() == 1 => t.chars().next().map(|c| c.to_ascii_lowercase()),
        _ => None,
    };
    let Some(ch) = key_ch else {
        return false;
    };

    if ctrl {
        if let Some(ink) = &mut s.ink_session {
            match ch {
                'z' if ev.mods.shift => {
                    if let Some(m) = ink.redo.pop() {
                        ink.marks.push(m);
                    }
                    return true;
                }
                'z' => {
                    if let Some(m) = ink.marks.pop() {
                        ink.redo.push(m);
                    }
                    return true;
                }
                'y' => {
                    if let Some(m) = ink.redo.pop() {
                        ink.marks.push(m);
                    }
                    return true;
                }
                _ => {}
            }
        }
        return false;
    }

    if tx.text_focused() {
        return false;
    }

    if let Some(ink) = &mut s.ink_session {
        let mut armed = false;
        match ch {
            'a' => {
                ink.tool = Some(InkToolMode::Draw(SnapTool::Arrow));
                armed = true;
            }
            'b' => {
                ink.tool = Some(InkToolMode::Draw(SnapTool::Box));
                armed = true;
            }
            'o' => {
                ink.tool = Some(InkToolMode::Draw(SnapTool::Ellipse));
                armed = true;
            }
            'p' => {
                ink.tool = Some(InkToolMode::Draw(SnapTool::Pen));
                armed = true;
            }
            'h' => {
                ink.tool = Some(InkToolMode::Draw(SnapTool::Highlight));
                armed = true;
            }
            't' => {
                ink.tool = Some(InkToolMode::Draw(SnapTool::Text));
                armed = true;
            }
            'n' => {
                ink.tool = Some(InkToolMode::Draw(SnapTool::Step));
                armed = true;
            }
            'r' => {
                ink.tool = Some(InkToolMode::Draw(SnapTool::Redact));
                armed = true;
            }
            '1'..='8' => {
                ink.color_idx = (ch as u8 - b'1') as usize;
                return true;
            }
            _ => {}
        }
        if armed {
            sync_click_through(s);
            return true;
        }
    }
    false
}

/// Keep the fullscreen Ink canvas click-through whenever no tool is armed.
pub fn sync_click_through(s: &mut AppState) {
    let want = s.ink_session.as_ref().is_none_or(|i| i.tool.is_none());
    if want != s.ink_click_through_active
        && let Some(w) = &s.ink_window
        && !w.is_closed()
    {
        let _ = w.set_click_through(want);
        s.ink_click_through_active = want;
    }
}

pub fn close(s: &mut AppState) {
    if let Some(w) = s.ink_window.take() {
        w.close();
    }
    if let Some(w) = s.ink_bar_window.take() {
        w.close();
    }
    s.ink_click_through_active = false;
}

fn canvas_window_view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let t = crate::theme::theme_for_state(s, cx.system_dark());
    ink_canvas_surface(s, &t, cx.window_size().into(), false)
}

fn toolbar_window_view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let t = crate::theme::theme_for_state(s, cx.system_dark());
    row()
        .key("ink-bar-win-root")
        .w_full()
        .h_full()
        .center()
        .child(ink_toolbar_pill(s, &t))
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

fn snap_ink_point(
    nx: f32,
    ny: f32,
    magnetic: bool,
    bounds: Option<Rect>,
    targets: &[Rect],
) -> [f32; 2] {
    if !magnetic {
        return [nx.clamp(0.0, 1.0), ny.clamp(0.0, 1.0)];
    }
    if let Some(b) = bounds
        && b.width > 0
        && b.height > 0
        && !targets.is_empty()
    {
        let mut all = Vec::with_capacity(targets.len() + 1);
        all.push(Rect::new(0, 0, b.width, b.height));
        all.extend_from_slice(targets);
        let p = PointF::new(
            f64::from(nx) * f64::from(b.width),
            f64::from(ny) * f64::from(b.height),
        );
        let snapped = snap_point(p, &all);
        return [
            (snapped.x as f32 / b.width as f32).clamp(0.0, 1.0),
            (snapped.y as f32 / b.height as f32).clamp(0.0, 1.0),
        ];
    }
    [nx.clamp(0.0, 1.0), ny.clamp(0.0, 1.0)]
}

/// Reusable Live Ink overlay canvas + floating top toolbar (used in headless verification scenes).
#[must_use]
pub fn ink_surface(s: &AppState, t: &Theme, size: [f32; 2]) -> El {
    ink_canvas_surface(s, t, size, true)
}

fn ink_canvas_surface(s: &AppState, t: &Theme, [vw, vh]: [f32; 2], include_toolbar: bool) -> El {
    let Some(ink) = &s.ink_session else {
        return el().key("ink-empty");
    };

    let cw = vw.max(320.0);
    let ch = vh.max(240.0);
    let marks = ink.marks.clone();
    let draft = ink.draft.clone();
    let region = ink.region_rect;
    let window_mode = ink.tool == Some(InkToolMode::Window);
    let win_targets = s.wt_deep.ink_window_targets.clone();
    let disp_bounds = s.wt_deep.ink_display_bounds;

    // Optional live redaction preview backdrop when Blur or Pixelate redaction is active.
    let needs_backdrop = (ink.tool == Some(InkToolMode::Draw(SnapTool::Redact))
        && ink.redact_style != "blackout")
        || ink
            .marks
            .iter()
            .any(|m| m.tool == SnapTool::Redact && m.redact_style != "blackout");
    let redact_backdrop = if needs_backdrop
        && let Some(key) = &s.wt_deep.ink_redaction_backdrop_key
        && let Some(px) = s.media.pixels(key)
    {
        el().key("ink-redact-backdrop")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .opacity(0.28)
            .pixels_fit(px, SurfaceFit::Stretch)
    } else {
        el().key("ink-redact-backdrop-none")
    };

    let drawing_layer = canvas_with(move |_, _| {
        let mut sh = Shape::new();
        if window_mode
            && let Some(db) = disp_bounds
            && db.width > 0
            && db.height > 0
        {
            for r in &win_targets {
                let x = (r.x as f32 / db.width as f32) * cw;
                let y = (r.y as f32 / db.height as f32) * ch;
                let w = (r.width as f32 / db.width as f32) * cw;
                let h = (r.height as f32 / db.height as f32) * ch;
                sh = sh.stroke(
                    vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h], [x, y]],
                    1.5,
                    Color::srgb_u8(89, 175, 255).alpha(0.45),
                );
            }
        }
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
                el().key(format!("ink-step-lbl-{}", m.id))
                    .pin(Some(x - 12.0), Some(y - 10.0), None, None)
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
                el().key(format!("ink-txt-lbl-{}", m.id))
                    .pin(Some(x + 8.0), Some(y + 5.0), None, None)
                    .child(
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
            let targets = s.wt_deep.ink_window_targets.clone();
            let disp_bounds = s.wt_deep.ink_display_bounds;
            let Some(ink) = &mut s.ink_session else {
                return;
            };
            let Some(mode) = ink.tool else {
                return;
            };
            let w = d.w.max(1.0);
            let h = d.h.max(1.0);
            let raw_nx = (d.x / w).clamp(0.0, 1.0);
            let raw_ny = (d.y / h).clamp(0.0, 1.0);
            let raw_sx = (d.start_x / w).clamp(0.0, 1.0);
            let raw_sy = (d.start_y / h).clamp(0.0, 1.0);

            match mode {
                InkToolMode::Region => {
                    if matches!(d.phase, Phase::Down | Phase::Move) {
                        ink.region_rect = Some([
                            raw_sx.min(raw_nx),
                            raw_sy.min(raw_ny),
                            (raw_nx - raw_sx).abs().max(0.02),
                            (raw_ny - raw_sy).abs().max(0.02),
                        ]);
                    }
                }
                InkToolMode::Window => {
                    if d.phase == Phase::Up
                        && !d.cancelled()
                        && let Some(db) = disp_bounds
                        && db.width > 0
                        && db.height > 0
                    {
                        let px = (raw_nx * db.width as f32) as i32;
                        let py = (raw_ny * db.height as f32) as i32;
                        if let Some(hit) = targets.iter().find(|r| {
                            px >= r.x && px < r.x + r.width && py >= r.y && py < r.y + r.height
                        }) {
                            ink.region_rect = Some([
                                (hit.x as f32 / db.width as f32).clamp(0.0, 1.0),
                                (hit.y as f32 / db.height as f32).clamp(0.0, 1.0),
                                (hit.width as f32 / db.width as f32).clamp(0.02, 1.0),
                                (hit.height as f32 / db.height as f32).clamp(0.02, 1.0),
                            ]);
                            ink.tool = None;
                        }
                    }
                }
                InkToolMode::Draw(tool) => {
                    let magnetic = ink.snap_edges
                        && !d.press_mods.alt
                        && matches!(tool, SnapTool::Box | SnapTool::Ellipse | SnapTool::Arrow);
                    let [nx, ny] = snap_ink_point(raw_nx, raw_ny, magnetic, disp_bounds, &targets);
                    match d.phase {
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
                            let text_val = if tool == SnapTool::Text {
                                let v = ink.callout_input.text.trim();
                                if v.is_empty() {
                                    "Note".to_owned()
                                } else {
                                    v.to_owned()
                                }
                            } else {
                                String::new()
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
                                text: text_val,
                                infill: ink.infill,
                                redact_style: ink.redact_style.clone(),
                            });
                        }
                        Phase::Move => {
                            if let Some(m) = &mut ink.draft {
                                m.end = SnapMark::constrain(
                                    m.tool,
                                    m.start,
                                    [nx, ny],
                                    d.press_mods.shift,
                                );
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
                    }
                }
            }
        });

    let mut root = el()
        .key("ink-root")
        .w_full()
        .h_full()
        .child(redact_backdrop)
        .child(drawing_layer)
        .child(labels)
        .child(hit_surface);
    if include_toolbar {
        root = root.child(
            row()
                .key("ink-toolbar-wrap")
                .pin(Some(0.0), Some(16.0), Some(0.0), None)
                .justify_center()
                .child(ink_toolbar_pill(s, t)),
        );
    }

    // Hint pill for Region / Window capture area selection
    if matches!(ink.tool, Some(InkToolMode::Region | InkToolMode::Window)) {
        let hint = if ink.tool == Some(InkToolMode::Region) {
            "Drag a capture region · Esc to cancel"
        } else {
            "Click a highlighted window to lock capture area · Esc to cancel"
        };
        root = root.child(
            row()
                .key("ink-mode-tip")
                .pin(Some(0.0), None, Some(0.0), Some(22.0))
                .justify_center()
                .child(
                    row()
                        .px(14.0)
                        .h(34.0)
                        .gap(8.0)
                        .center()
                        .radius(17.0)
                        .fill(t.pill)
                        .border(1.0, t.pill_border)
                        .child(text(hint).font(font(12.0, 550.0)).color(t.text)),
                ),
        );
    }

    if let Some(err) = &s.wt_deep.ink_error {
        root = root.child(
            row()
                .key("ink-err-banner")
                .pin(Some(0.0), Some(66.0), Some(0.0), None)
                .justify_center()
                .child(
                    row()
                        .px(12.0)
                        .py(6.0)
                        .gap(8.0)
                        .center_y()
                        .radius(10.0)
                        .fill(t.red_wash)
                        .border(1.0, t.red.alpha(0.5))
                        .on_press(|s: &mut AppState| s.wt_deep.ink_error = None)
                        .child(
                            text(format!("{err} · Dismiss"))
                                .font(font(11.5, 550.0))
                                .color(t.red_text),
                        ),
                ),
        );
    }

    root
}

fn ink_toolbar_pill(s: &AppState, t: &Theme) -> El {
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
                    let mut load_backdrop = false;
                    if let Some(i) = &mut s.ink_session {
                        if i.tool == Some(InkToolMode::Draw(tool)) {
                            i.tool = None;
                        } else {
                            i.tool = Some(InkToolMode::Draw(tool));
                            load_backdrop =
                                tool == SnapTool::Redact && i.redact_style != "blackout";
                        }
                    }
                    if load_backdrop && let Some(b) = s.backend.clone() {
                        b.live_redaction_backdrop(s.wt_deep.ink_display_bounds);
                    }
                })
                .child(icon(tool_icon(tool), 14.0).color(if on { Color::WHITE } else { t.text })),
        );
    }

    let color_or_redact = if ink.tool == Some(InkToolMode::Draw(SnapTool::Redact)) {
        let mut r = row().key("ink-redact-modes").gap(4.0).center_y();
        for (style, core_style, label) in [
            ("blackout", SnapRedactStyle::Blackout, "Blackout"),
            ("blur", SnapRedactStyle::Blur, "Blur"),
            ("pixelate", SnapRedactStyle::Pixelate, "Pixelate"),
        ] {
            let on = ink.redact_style == style;
            r = r.child(
                pill_button(t, format!("ink-redact-{style}"), label, None, on).on_press(
                    move |s: &mut AppState| {
                        if let Some(i) = &mut s.ink_session {
                            i.redact_style = style.to_owned();
                        }
                        if let Some(b) = s.backend.clone() {
                            b.live_drawing_action(LiveDrawingAction::RedactStyle {
                                style: core_style,
                            });
                            if style != "blackout" {
                                b.live_redaction_backdrop(s.wt_deep.ink_display_bounds);
                            }
                        }
                    },
                ),
            );
        }
        r
    } else {
        let mut swatches = row().key("ink-swatches").gap(5.0).center_y();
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
        swatches
    };

    let wt_id = ink.walkthrough_id.clone();
    let countdown_wt_id = wt_id.clone();
    let mut bar = row()
        .px(12.0)
        .py(7.0)
        .gap(7.0)
        .center_y()
        .radius(14.0)
        .fill(t.pill)
        .border(1.0, t.pill_border)
        .shadow(12.0, 32.0, t.shadow)
        .child(tool_btns)
        .child(el().w(1.0).h(20.0).fill(t.border_strong))
        .child(color_or_redact)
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
                let next = if let Some(i) = &mut s.ink_session {
                    i.infill = !i.infill;
                    Some(i.infill)
                } else {
                    None
                };
                if let Some(enabled) = next
                    && let Some(b) = s.backend.clone()
                {
                    b.live_drawing_action(LiveDrawingAction::Infill { enabled });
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
                let next = if let Some(i) = &mut s.ink_session {
                    i.snap_edges = !i.snap_edges;
                    Some(i.snap_edges)
                } else {
                    None
                };
                if let Some(enabled) = next
                    && let Some(b) = s.backend.clone()
                {
                    b.live_drawing_action(LiveDrawingAction::SnapEdges { enabled });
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
                    i.tool = if i.tool == Some(InkToolMode::Region) {
                        None
                    } else {
                        Some(InkToolMode::Region)
                    };
                }
            }),
        )
        .child(
            pill_button(
                t,
                "ink-window",
                "Window",
                Some(&icons::MONITOR),
                ink.tool == Some(InkToolMode::Window),
            )
            .on_press(|s: &mut AppState| {
                if let Some(i) = &mut s.ink_session {
                    i.tool = if i.tool == Some(InkToolMode::Window) {
                        None
                    } else {
                        Some(InkToolMode::Window)
                    };
                }
            }),
        );

    if ink.region_rect.is_some() {
        bar = bar.child(
            icon_button(
                t,
                "ink-clear-region",
                "Clear capture region",
                &icons::CROP,
                t.amber_text,
                28.0,
            )
            .on_press(|s: &mut AppState| {
                if let Some(i) = &mut s.ink_session {
                    i.region_rect = None;
                }
            }),
        );
    }

    if ink.auto_mode {
        let cur_delay = ink.delay_secs;
        let lbl = if cur_delay == 0 {
            "0s".to_owned()
        } else {
            format!("{cur_delay}s")
        };
        bar = bar.child(
            pill_button(t, "ink-delay", lbl, Some(&icons::CLOCK), cur_delay > 0).on_press(
                move |s: &mut AppState| {
                    let pos = DELAY_CYCLE
                        .iter()
                        .position(|&d| d == cur_delay)
                        .unwrap_or(0);
                    let next = DELAY_CYCLE[(pos + 1) % DELAY_CYCLE.len()];
                    if let Some(i) = &mut s.ink_session {
                        i.delay_secs = next;
                    }
                    s.walkthrough_ui.capture_delay_secs = next;
                    if let Some(b) = s.backend.clone() {
                        b.live_drawing_action(LiveDrawingAction::Delay {
                            seconds: u16::from(next),
                        });
                    }
                },
            ),
        );
    }

    bar = bar.child(
        pill_button(t, "ink-keep", "Keep", Some(&icons::PIN), ink.keep_marks).on_press(
            |s: &mut AppState| {
                let next = if let Some(i) = &mut s.ink_session {
                    i.keep_marks = !i.keep_marks;
                    Some(i.keep_marks)
                } else {
                    None
                };
                if let Some(enabled) = next
                    && let Some(b) = s.backend.clone()
                {
                    b.live_drawing_action(LiveDrawingAction::Keep { enabled });
                }
            },
        ),
    );

    if !ink.auto_mode {
        bar = bar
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
                    "ink-redo",
                    "Redo",
                    &icons::REDO,
                    if ink.redo.is_empty() { t.faint } else { t.text },
                    28.0,
                )
                .on_press(|s: &mut AppState| {
                    if let Some(i) = &mut s.ink_session
                        && let Some(m) = i.redo.pop()
                    {
                        i.marks.push(m);
                    }
                }),
            );
    }

    bar = bar.child(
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
                i.next_step = 1;
            }
        }),
    );

    if ink.tool == Some(InkToolMode::Draw(SnapTool::Text)) {
        bar = bar.child(
            el().key("ink-callout-wrap")
                .w(124.0)
                .child(single_line_input(
                    t,
                    "ink-callout-text",
                    "Text label…",
                    &ink.callout_input,
                    |s| {
                        if let Some(i) = &mut s.ink_session {
                            &mut i.callout_input
                        } else {
                            &mut s.wt_deep.fallback_edit
                        }
                    },
                )),
        );
    }

    if ink.countdown_secs > 0.0 {
        let secs = ink.countdown_secs.ceil() as u32;
        bar = bar.child(
            pill_button(
                t,
                "ink-cancel-countdown",
                format!("{secs}s ×"),
                Some(&icons::CLOCK),
                false,
            )
            .on_press(move |s: &mut AppState| {
                if let Some(i) = &mut s.ink_session {
                    i.countdown_secs = 0.0;
                }
                if let Some(b) = s.backend.clone() {
                    b.cancel_snap_countdown(countdown_wt_id.clone());
                }
            }),
        );
    }

    bar = bar
        .child(
            pill_button(
                t,
                "ink-snap-now",
                if s.wt_deep.ink_busy {
                    "Saving…"
                } else {
                    "Snap"
                },
                Some(&icons::CAMERA),
                true,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if s.wt_deep.ink_busy {
                    return;
                }
                let (keep, region_rect, marks) = match &s.ink_session {
                    Some(i) => (i.keep_marks, i.region_rect, i.marks.clone()),
                    None => return,
                };
                if let Some(b) = s.backend.clone() {
                    s.wt_deep.ink_busy = true;
                    b.capture_live_ink_snapshot(
                        wt_id.clone(),
                        s.wt_deep.ink_display_bounds,
                        region_rect,
                        marks,
                        keep,
                    );
                } else {
                    let mut surf =
                        crate::media::RgbaSurface::from_cached(&make_demo_screenshot(1, 960, 600));
                    for m in &marks {
                        m.rasterize(&mut surf);
                    }
                    s.media.insert("shot-ink", surf.into_cached());
                    s.toast("Snapped live ink drawing", ToastTone::Success, tx);
                    if !keep && let Some(i) = &mut s.ink_session {
                        i.marks.clear();
                    }
                }
            }),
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

    bar
}
