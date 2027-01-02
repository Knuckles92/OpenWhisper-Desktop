//! Fullscreen Snap Region Picker & GPU Screenshot Markup Canvas (`SnapPicker` + `SnapCanvas`),
//! supporting drag-to-select, real OS window magnetic edge snapping, multi-monitor screen
//! switching (`choose_snap_screen`), all 8 markup tools (Arrow, Box, Ellipse, Pen, Highlight,
//! Text, Step #, Redact with blackout/pixelate/blur), Undo/Redo, and real RGBA PNG compositing
//! committed via `close_snap` (`keep_snap`, `save_walkthrough_shot_markup`,
//! `keep_meeting_screenshot`, or OS image clipboard).

use crate::app_models::{
    SNAP_PALETTE_RGBA, SnapDestination, SnapDragMode, SnapMark, SnapSessionState, SnapTool,
    snap_color,
};
use crate::icons;
use crate::state::{AppState, ToastTone};
use crate::theme::{Theme, font};
use crate::widgets::{badge, fmt_clock, icon_button, pill_button, single_line_input};
use ow_core::settings::SnapRedactStyle;
use ow_walkthrough::live::Action as LiveDrawingAction;
use ow_walkthrough::snap::{PointF, Rect, snap_point};
use rune::{
    Color, Cx, Drag, El, Icon, Key, KeyEvent, Phase, Shape, SharedWindowSpec, SurfaceFit, Tx,
    WindowOptions, canvas_with, el, icon, row, text,
};

pub fn open(s: &mut AppState, tx: &mut Tx) {
    if let Some(b) = s.backend.clone()
        && !s.wt_deep.snap_ready_emitted
    {
        b.snap_ready();
    }
    if rune::is_headless() {
        return;
    }
    if s.snap_window.as_ref().is_some_and(|w| !w.is_closed()) {
        return;
    }
    s.snap_window = None;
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
        SharedWindowSpec::new("snap", "RustyWhisper Snap", size, window_view)
            .options(options)
            .poll(crate::poll)
            .on_key_capture(on_snap_key)
            .on_close(|s, _| {
                s.snap_window = None;
                cancel(s);
            }),
    );
    s.snap_window = Some(handle);
}

fn cancel(s: &mut AppState) {
    s.snap_session = None;
    s.wt_deep.snap_meeting_target = None;
    s.wt_deep.snap_ready_emitted = false;
    close(s);
}

pub(crate) fn escape(s: &mut AppState) -> bool {
    let Some(sn) = &mut s.snap_session else {
        return false;
    };
    if sn.inline_text_pos.take().is_some() {
        sn.inline_text_edit = rune::TextEdit::new("");
        return true;
    }
    if sn.editing_markup {
        sn.frame = sn.original_frame.clone();
        sn.editing_markup = false;
    } else {
        cancel(s);
    }
    true
}

fn enter_markup_mode(sn: &mut SnapSessionState, tool: Option<SnapTool>) {
    if !sn.editing_markup {
        let mut surf = crate::media::RgbaSurface::from_cached(&sn.original_frame);
        if sn.has_selection {
            let x = (sn.selection[0] * surf.width as f32).round() as u32;
            let y = (sn.selection[1] * surf.height as f32).round() as u32;
            let w = (sn.selection[2] * surf.width as f32).round().max(8.0) as u32;
            let h = (sn.selection[3] * surf.height as f32).round().max(8.0) as u32;
            surf = surf.crop(x, y, w, h);
        }
        sn.frame = surf.into_cached();
        sn.editing_markup = true;
    }
    if let Some(t) = tool {
        sn.tool = t;
    }
}

fn commit_inline_text(sn: &mut SnapSessionState) {
    let Some(pos) = sn.inline_text_pos.take() else {
        return;
    };
    let words = sn.inline_text_edit.text.trim().to_owned();
    sn.inline_text_edit = rune::TextEdit::new("");
    if words.is_empty() {
        return;
    }
    let id = sn.next_id;
    sn.next_id += 1;
    sn.marks.push(SnapMark {
        id,
        tool: SnapTool::Text,
        color_idx: sn.color_idx,
        stroke_width: sn.stroke_width,
        start: pos,
        end: pos,
        points: vec![pos],
        step_num: 0,
        text: words,
        infill: sn.infill,
        redact_style: sn.redact_style.clone(),
    });
    sn.redo.clear();
}

pub(crate) fn on_snap_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.snap_session.is_none() {
        return false;
    }
    let ctrl = ev.mods.ctrl || ev.mods.cmd;
    match &ev.key {
        Key::Escape => return escape(s),
        Key::Enter => {
            if let Some(sn) = &mut s.snap_session
                && sn.inline_text_pos.is_some()
            {
                commit_inline_text(sn);
                return true;
            }
            if !tx.text_focused() {
                commit_snap_session(s, tx);
                return true;
            }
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
        if let Some(sn) = &mut s.snap_session {
            match ch {
                'z' if ev.mods.shift => {
                    if let Some(m) = sn.redo.pop() {
                        sn.marks.push(m);
                    }
                    return true;
                }
                'z' => {
                    if let Some(m) = sn.marks.pop() {
                        sn.redo.push(m);
                    }
                    return true;
                }
                'y' => {
                    if let Some(m) = sn.redo.pop() {
                        sn.marks.push(m);
                    }
                    return true;
                }
                'a' if !sn.editing_markup => {
                    sn.has_selection = true;
                    sn.selection = [0.0, 0.0, 1.0, 1.0];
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

    if let Some(sn) = &mut s.snap_session {
        let picked_tool = match ch {
            'a' => Some(SnapTool::Arrow),
            'b' => Some(SnapTool::Box),
            'o' => Some(SnapTool::Ellipse),
            'p' => Some(SnapTool::Pen),
            'h' => Some(SnapTool::Highlight),
            't' => Some(SnapTool::Text),
            'n' => Some(SnapTool::Step),
            'r' => Some(SnapTool::Redact),
            _ => None,
        };
        if let Some(tool) = picked_tool {
            commit_inline_text(sn);
            if !sn.editing_markup && sn.has_selection {
                enter_markup_mode(sn, Some(tool));
            } else {
                sn.tool = tool;
            }
            return true;
        }
        match ch {
            '1'..='8' => {
                sn.color_idx = (ch as u8 - b'1') as usize;
                return true;
            }
            's' => {
                sn.snapping = !sn.snapping;
                return true;
            }
            'i' => {
                sn.infill = !sn.infill;
                return true;
            }
            'c' if sn.editing_markup => {
                sn.marks.clear();
                sn.redo.clear();
                sn.next_step = 1;
                return true;
            }
            _ => {}
        }
    }
    false
}

fn hit_test_selection_handle(nx: f32, ny: f32, sel: [f32; 4], w: f32, h: f32) -> SnapDragMode {
    let tol_x = (14.0 / w.max(1.0)).clamp(0.008, 0.04);
    let tol_y = (14.0 / h.max(1.0)).clamp(0.008, 0.04);
    let [x, y, sw, sh] = sel;
    let r = x + sw;
    let b = y + sh;
    let mx = x + sw * 0.5;
    let my = y + sh * 0.5;
    let near = |px: f32, py: f32| (nx - px).abs() <= tol_x && (ny - py).abs() <= tol_y;

    if near(x, y) {
        SnapDragMode::ResizeNW
    } else if near(r, y) {
        SnapDragMode::ResizeNE
    } else if near(r, b) {
        SnapDragMode::ResizeSE
    } else if near(x, b) {
        SnapDragMode::ResizeSW
    } else if near(mx, y) {
        SnapDragMode::ResizeN
    } else if near(r, my) {
        SnapDragMode::ResizeE
    } else if near(mx, b) {
        SnapDragMode::ResizeS
    } else if near(x, my) {
        SnapDragMode::ResizeW
    } else if nx >= x && nx <= r && ny >= y && ny <= b {
        SnapDragMode::Move
    } else {
        SnapDragMode::New
    }
}

pub fn close(s: &mut AppState) {
    if let Some(w) = s.snap_window.take() {
        w.close();
    }
}

fn window_view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let t = crate::theme::theme_for_state(s, cx.system_dark());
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

fn snap_normalized(
    nx: f32,
    ny: f32,
    snapping: bool,
    frame_w: u32,
    frame_h: u32,
    targets: &[Rect],
) -> [f32; 2] {
    if !snapping {
        return [nx.clamp(0.0, 1.0), ny.clamp(0.0, 1.0)];
    }
    if !targets.is_empty() && frame_w > 0 && frame_h > 0 {
        let mut all_targets = Vec::with_capacity(targets.len() + 1);
        all_targets.push(Rect::new(0, 0, frame_w as i32, frame_h as i32));
        all_targets.extend_from_slice(targets);
        let p = PointF::new(
            f64::from(nx) * f64::from(frame_w),
            f64::from(ny) * f64::from(frame_h),
        );
        let snapped = snap_point(p, &all_targets);
        return [
            (snapped.x as f32 / frame_w as f32).clamp(0.0, 1.0),
            (snapped.y as f32 / frame_h as f32).clamp(0.0, 1.0),
        ];
    }
    let guide_snap = |v: f32| {
        for guide in [0.0_f32, 0.04, 0.5, 0.96, 1.0] {
            if (v - guide).abs() < 0.015 {
                return guide;
            }
        }
        v.clamp(0.0, 1.0)
    };
    [guide_snap(nx), guide_snap(ny)]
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
    let (px_w, px_h) = if snap.has_selection && !editing {
        (
            (sel[2] * snap.frame.width as f32).round() as u32,
            (sel[3] * snap.frame.height as f32).round() as u32,
        )
    } else {
        (snap.frame.width, snap.frame.height)
    };

    let marks = snap.marks.clone();
    let draft = snap.draft.clone();
    let has_sel = snap.has_selection;
    // A saved screenshot or a cropped region can have a different aspect ratio
    // from this display. Give the texture, marks and pointer the same fitted bounds.
    let image_w = snap.frame.width.max(1) as f32;
    let image_h = snap.frame.height.max(1) as f32;
    let scale = (vw / image_w).min(vh / image_h);
    let (canvas_w, canvas_h) = (image_w * scale, image_h * scale);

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
                        el().key(format!("snap-step-lbl-{}", m.id))
                            .pin(Some(x - 12.0), Some(y - 10.0), None, None)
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
                        el().key(format!("snap-txt-lbl-{}", m.id))
                            .pin(Some(x + 8.0), Some(y + 5.0), None, None)
                            .child(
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
        .on_drag(|s: &mut AppState, d: &mut Drag, tx: &mut Tx| {
            let targets = s.wt_deep.snap_window_targets.clone();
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
                let magnetic = snap.snapping && !d.press_mods.alt;
                let [ax, ay] = snap_normalized(
                    sx,
                    sy,
                    magnetic,
                    snap.frame.width,
                    snap.frame.height,
                    &targets,
                );
                let [bx, by] = snap_normalized(
                    nx,
                    ny,
                    magnetic,
                    snap.frame.width,
                    snap.frame.height,
                    &targets,
                );
                match d.phase {
                    Phase::Down => {
                        if snap.has_selection {
                            snap.drag_mode =
                                hit_test_selection_handle(sx, sy, snap.selection, w, h);
                            snap.drag_origin_selection = snap.selection;
                        } else {
                            snap.drag_mode = SnapDragMode::New;
                        }
                        if snap.drag_mode == SnapDragMode::New {
                            snap.has_selection = true;
                            snap.selection = [ax, ay, 0.01, 0.01];
                        }
                    }
                    Phase::Move => {
                        let [ox, oy, ow, oh] = snap.drag_origin_selection;
                        let or = ox + ow;
                        let ob = oy + oh;
                        let min_s = 0.02_f32;
                        match snap.drag_mode {
                            SnapDragMode::New => {
                                snap.has_selection = true;
                                snap.selection = [
                                    ax.min(bx),
                                    ay.min(by),
                                    (bx - ax).abs().max(0.01),
                                    (by - ay).abs().max(0.01),
                                ];
                            }
                            SnapDragMode::Move => {
                                let dx = nx - sx;
                                let dy = ny - sy;
                                let x = (ox + dx).clamp(0.0, (1.0 - ow).max(0.0));
                                let y = (oy + dy).clamp(0.0, (1.0 - oh).max(0.0));
                                snap.selection = [x, y, ow, oh];
                            }
                            SnapDragMode::ResizeNW => {
                                let x = bx.min(or - min_s).clamp(0.0, 1.0);
                                let y = by.min(ob - min_s).clamp(0.0, 1.0);
                                snap.selection = [x, y, or - x, ob - y];
                            }
                            SnapDragMode::ResizeN => {
                                let y = by.min(ob - min_s).clamp(0.0, 1.0);
                                snap.selection = [ox, y, ow, ob - y];
                            }
                            SnapDragMode::ResizeNE => {
                                let r = bx.max(ox + min_s).clamp(0.0, 1.0);
                                let y = by.min(ob - min_s).clamp(0.0, 1.0);
                                snap.selection = [ox, y, r - ox, ob - y];
                            }
                            SnapDragMode::ResizeE => {
                                let r = bx.max(ox + min_s).clamp(0.0, 1.0);
                                snap.selection = [ox, oy, r - ox, oh];
                            }
                            SnapDragMode::ResizeSE => {
                                let r = bx.max(ox + min_s).clamp(0.0, 1.0);
                                let b = by.max(oy + min_s).clamp(0.0, 1.0);
                                snap.selection = [ox, oy, r - ox, b - oy];
                            }
                            SnapDragMode::ResizeS => {
                                let b = by.max(oy + min_s).clamp(0.0, 1.0);
                                snap.selection = [ox, oy, ow, b - oy];
                            }
                            SnapDragMode::ResizeSW => {
                                let x = bx.min(or - min_s).clamp(0.0, 1.0);
                                let b = by.max(oy + min_s).clamp(0.0, 1.0);
                                snap.selection = [x, oy, or - x, b - oy];
                            }
                            SnapDragMode::ResizeW => {
                                let x = bx.min(or - min_s).clamp(0.0, 1.0);
                                snap.selection = [x, oy, or - x, oh];
                            }
                        }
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
            if snap.tool == SnapTool::Text {
                if d.phase == Phase::Down {
                    let had_inline = snap.inline_text_pos.is_some();
                    commit_inline_text(snap);
                    if !had_inline {
                        snap.inline_text_pos = Some([nx, ny]);
                        let mut edit = rune::TextEdit::new("");
                        edit.focused = true;
                        snap.inline_text_edit = edit;
                        tx.focus_when_shown_and_reveal("snap-inline-text", false);
                    }
                }
                return;
            }
            match d.phase {
                Phase::Down => {
                    commit_inline_text(snap);
                    let id = snap.next_id;
                    snap.next_id += 1;
                    let step_num = if snap.tool == SnapTool::Step {
                        let n = snap.next_step;
                        snap.next_step += 1;
                        n
                    } else {
                        0
                    };
                    snap.draft = Some(SnapMark {
                        id,
                        tool: snap.tool,
                        color_idx: snap.color_idx,
                        stroke_width: snap.stroke_width,
                        start: [nx, ny],
                        end: [nx, ny],
                        points: vec![[nx, ny]],
                        step_num,
                        text: String::new(),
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
        let context_text = match &snap.destination {
            SnapDestination::MeetingScreenshot { .. } => {
                if let Some(target) = &s.wt_deep.snap_meeting_target {
                    format!(
                        "Meeting · {} · Drag to select a region",
                        fmt_clock(target.seconds)
                    )
                } else {
                    "Meeting screenshot · Drag to select a region".to_owned()
                }
            }
            SnapDestination::WalkthroughShot { .. } => {
                "Walkthrough recording · Drag to select a region (Esc to cancel)".to_owned()
            }
            SnapDestination::Standalone => {
                "Drag to select a capture region · Press Enter to keep or Esc to cancel".to_owned()
            }
        };

        let mut pill = row()
            .max_w((vw - 24.0).max(300.0))
            .flex_wrap()
            .justify_center()
            .px(14.0)
            .py(7.0)
            .min_h(38.0)
            .gap(10.0)
            .center_y()
            .radius(19.0)
            .fill(t.pill)
            .border(1.0, t.pill_border)
            .shadow(10.0, 28.0, t.shadow)
            .child(icon(&icons::CROP, 15.0).color(t.accent_soft))
            .child(
                text(context_text)
                    .font(font(12.5, 550.0))
                    .color(t.text)
                    .wrap(),
            )
            .child(badge(format!("{px_w} × {px_h} px"), t.accent_soft, t.tint));

        // Multi-monitor screen selector (`choose_snap_screen`)
        if s.wt_deep.snap_displays.len() > 1 {
            pill = pill.child(el().w(1.0).h(18.0).fill(t.border_strong));
            for disp in &s.wt_deep.snap_displays {
                let idx = disp.index;
                let active = s.wt_deep.snap_selected_display == idx;
                let lbl = format!("Screen {}", idx + 1);
                pill = pill.child(
                    row()
                        .key(format!("snap-disp-{idx}"))
                        .role("radio")
                        .label(format!("Switch to {lbl}"))
                        .checked(active)
                        .focusable(true)
                        .px(8.0)
                        .h(24.0)
                        .center()
                        .radius(7.0)
                        .fill(if active { t.accent } else { t.field })
                        .border(1.0, if active { t.accent } else { t.border })
                        .on_press(move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.choose_snap_screen(idx);
                            } else {
                                s.wt_deep.snap_selected_display = idx;
                            }
                        })
                        .child(
                            text(lbl)
                                .font(font(11.0, if active { 650.0 } else { 500.0 }))
                                .color(if active { Color::WHITE } else { t.muted }),
                        ),
                );
            }
        }

        row()
            .key("snap-picker-hint")
            .pin(Some(0.0), Some(18.0), Some(0.0), None)
            .justify_center()
            .child(pill)
    } else {
        markup_toolbar(s, t, vw)
    };

    let bottom_bar = row()
        .key("snap-bottom-bar")
        .pin(Some(0.0), None, Some(0.0), Some(20.0))
        .justify_center()
        .child(
            row()
                .max_w((vw - 24.0).max(300.0))
                .flex_wrap()
                .justify_center()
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
                        .key("snap-picker-actions")
                        .flex_wrap()
                        .max_w((vw - 48.0).max(280.0))
                        .gap(6.0)
                        .center_y()
                        .child(
                            pill_button(
                                t,
                                "snap-full",
                                "Whole Screen",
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
                                let next = if let Some(sn) = &mut s.snap_session {
                                    sn.snapping = !sn.snapping;
                                    Some(sn.snapping)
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
                            pill_button(t, "snap-annotate", "Annotate", Some(&icons::EDIT), false)
                                .on_press(|s: &mut AppState| {
                                    if let Some(sn) = &mut s.snap_session {
                                        enter_markup_mode(sn, Some(SnapTool::Arrow));
                                    }
                                }),
                        )
                } else {
                    row()
                        .key("snap-markup-actions")
                        .gap(6.0)
                        .center_y()
                        .child(badge(
                            format!(
                                "{} {}",
                                snap.marks.len(),
                                if snap.marks.len() == 1 {
                                    "mark"
                                } else {
                                    "marks"
                                }
                            ),
                            t.muted,
                            t.field,
                        ))
                        .child(
                            pill_button(t, "snap-back-crop", "Region", Some(&icons::CROP), false)
                                .on_press(|s: &mut AppState| {
                                    if let Some(sn) = &mut s.snap_session {
                                        sn.frame = sn.original_frame.clone();
                                        sn.editing_markup = false;
                                    }
                                }),
                        )
                })
                .child(
                    pill_button(t, "snap-save-png", "Save PNG…", Some(&icons::SAVE), false)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            let Some(sn) = s.snap_session.as_ref() else {
                                return;
                            };
                            let composited = sn.export_composited();
                            if let Some(b) = s.backend.clone() {
                                b.save_png_to_disk(composited);
                            } else {
                                s.toast(
                                    "Save PNG requires a live backend session",
                                    ToastTone::Info,
                                    tx,
                                );
                            }
                        }),
                )
                .child(
                    pill_button(
                        t,
                        "snap-save",
                        match &snap.destination {
                            SnapDestination::Standalone => "Copy Image",
                            SnapDestination::WalkthroughShot {
                                shot_id: Some(_), ..
                            } => "Save Markup",
                            SnapDestination::WalkthroughShot { shot_id: None, .. } => {
                                "Keep Screenshot"
                            }
                            SnapDestination::MeetingScreenshot { .. } => "Save with Recording",
                        },
                        Some(&icons::CHECK),
                        true,
                    )
                    .on_press(commit_snap_session),
                )
                .child(
                    icon_button(t, "snap-cancel", "Cancel (Esc)", &icons::X, t.muted, 32.0)
                        .on_press(cancel),
                ),
        );

    // Floating corner pill anchored right beside the dragged region so your cursor
    // never has to cross the monitor to the bottom bar.
    let corner_pill = if !editing && snap.has_selection {
        let right = (sel[0] + sel[2]) * canvas_w;
        let bottom = (sel[1] + sel[3]) * canvas_h;
        let pill_w = 196.0_f32;
        let pill_h = 36.0_f32;
        let left = (right - pill_w).clamp(8.0, (canvas_w - pill_w - 8.0).max(8.0));
        let top = if bottom + pill_h + 8.0 <= canvas_h {
            bottom + 6.0
        } else {
            (bottom - pill_h - 8.0).max(8.0)
        };
        Some(
            row()
                .key("snap-corner-pill")
                .pin(Some(left), Some(top), None, None)
                .px(6.0)
                .py(4.0)
                .gap(5.0)
                .center_y()
                .radius(10.0)
                .fill(t.pill)
                .border(1.0, t.pill_border)
                .shadow(10.0, 24.0, t.shadow)
                .child(
                    pill_button(t, "snap-corner-keep", "Keep", Some(&icons::CHECK), true)
                        .h(28.0)
                        .on_press(commit_snap_session),
                )
                .child(
                    pill_button(t, "snap-corner-mark", "Mark", Some(&icons::EDIT), false)
                        .h(28.0)
                        .on_press(|s: &mut AppState| {
                            if let Some(sn) = &mut s.snap_session {
                                enter_markup_mode(sn, Some(SnapTool::Arrow));
                            }
                        }),
                )
                .child(
                    icon_button(
                        t,
                        "snap-corner-cancel",
                        "Cancel (Esc)",
                        &icons::X,
                        t.muted,
                        28.0,
                    )
                    .on_press(cancel),
                ),
        )
    } else {
        None
    };

    // Inline click-to-type text callout editor directly on the markup canvas
    let inline_editor = if editing && let Some([nx, ny]) = snap.inline_text_pos {
        let x = (nx * canvas_w).clamp(8.0, (canvas_w - 188.0).max(8.0));
        let y = (ny * canvas_h - 14.0).clamp(8.0, (canvas_h - 38.0).max(8.0));
        Some(
            el().key("snap-inline-text-wrap")
                .pin(Some(x), Some(y), None, None)
                .w(180.0)
                .child(single_line_input(
                    t,
                    "snap-inline-text",
                    "Type callout · Enter",
                    &snap.inline_text_edit,
                    |s| {
                        if let Some(sn) = &mut s.snap_session {
                            &mut sn.inline_text_edit
                        } else {
                            &mut s.wt_deep.fallback_edit
                        }
                    },
                )),
        )
    } else {
        None
    };

    let mut canvas_el = el()
        .key("snap-canvas")
        .pin(
            Some((vw - canvas_w) * 0.5),
            Some((vh - canvas_h) * 0.5),
            None,
            None,
        )
        .size(canvas_w, canvas_h)
        .child(backdrop)
        .child(vector_layer)
        .child(text_overlay)
        .child(hit_layer);
    if let Some(pill) = corner_pill {
        canvas_el = canvas_el.child(pill);
    }
    if let Some(editor) = inline_editor {
        canvas_el = canvas_el.child(editor);
    }

    el().key("snap-root")
        .w_full()
        .h_full()
        .fill(t.bg)
        .child(canvas_el)
        .child(top_banner)
        .child(bottom_bar)
}

fn markup_toolbar(s: &AppState, t: &Theme, vw: f32) -> El {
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
        let mut r = row().key("snap-redact-styles").gap(4.0).center_y();
        for (style, core_style, label) in [
            ("blackout", SnapRedactStyle::Blackout, "Blackout"),
            ("pixelate", SnapRedactStyle::Pixelate, "Pixelate"),
            ("blur", SnapRedactStyle::Blur, "Blur"),
        ] {
            let on = snap.redact_style == style;
            r = r.child(
                pill_button(t, format!("snap-redact-{style}"), label, None, on).on_press(
                    move |s: &mut AppState| {
                        if let Some(sn) = &mut s.snap_session {
                            sn.redact_style = style.to_string();
                        }
                        if let Some(b) = s.backend.clone() {
                            b.live_drawing_action(LiveDrawingAction::RedactStyle {
                                style: core_style,
                            });
                        }
                    },
                ),
            );
        }
        r
    } else {
        let mut swatches = row().key("snap-swatches").gap(5.0).center_y();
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
        .flex_wrap()
        .max_w((vw - 24.0).max(300.0))
        .justify_center()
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
        .child({
            let mut widths = row().key("snap-widths").gap(3.0).center_y();
            for (lbl, w_px) in [("S", 2.0_f32), ("M", 3.5_f32), ("L", 6.0_f32)] {
                let on = (snap.stroke_width - w_px).abs() < 0.5;
                widths = widths.child(
                    row()
                        .key(format!("snap-w-{lbl}"))
                        .role("radio")
                        .label(format!("Stroke {lbl}"))
                        .checked(on)
                        .focusable(true)
                        .size(24.0, 26.0)
                        .center()
                        .radius(6.0)
                        .fill(if on { t.tint } else { t.field })
                        .border(1.0, if on { t.accent } else { t.border })
                        .on_press(move |s: &mut AppState| {
                            if let Some(sn) = &mut s.snap_session {
                                sn.stroke_width = w_px;
                            }
                        })
                        .child(
                            text(lbl)
                                .font(font(10.5, if on { 700.0 } else { 520.0 }))
                                .color(if on { t.accent_soft } else { t.muted }),
                        ),
                );
            }
            widths
        })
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
                let next = if let Some(sn) = &mut s.snap_session {
                    sn.infill = !sn.infill;
                    Some(sn.infill)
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
                    sn.next_step = 1;
                }
            }),
        );

    if snap.tool == SnapTool::Text {
        bar = bar.child(
            el().key("snap-callout-wrap")
                .w(140.0)
                .child(single_line_input(
                    t,
                    "snap-callout-text",
                    "Callout text…",
                    &snap.callout_input,
                    |s| {
                        if let Some(sn) = &mut s.snap_session {
                            &mut sn.callout_input
                        } else {
                            &mut s.wt_deep.fallback_edit
                        }
                    },
                )),
        );
    }

    row()
        .key("snap-markup-toolbar")
        .pin(Some(0.0), Some(16.0), Some(0.0), None)
        .justify_center()
        .child(bar)
}

pub(crate) fn belongs_to(s: &AppState, id: &str) -> bool {
    matches!(s.snap_session.as_ref().map(|sn| &sn.destination),
        Some(SnapDestination::WalkthroughShot {walkthrough_id, ..}) if walkthrough_id == id)
}

pub(crate) fn discard_for(s: &mut AppState, id: &str) {
    if belongs_to(s, id) {
        cancel(s);
    }
}

/// Finish has the same effect as Keep followed by Finish, including while Keep is saving.
pub(crate) fn keep_for_guide(s: &mut AppState, id: &str, tx: &mut Tx) -> bool {
    if s.wt_deep.saving_snap_for.as_deref() == Some(id) {
        return true;
    }
    if !belongs_to(s, id) {
        return false;
    }
    commit_snap_session(s, tx);
    true
}

pub(crate) fn saved(s: &mut AppState, id: &str, success: bool) {
    if s.wt_deep.saving_snap_for.as_deref() != Some(id) {
        return;
    }
    s.wt_deep.saving_snap_for = None;
    if s.wt_deep.finishing && s.is_recording_walkthrough(id) {
        if success && let Some(b) = &s.backend {
            b.finish_walkthrough(id.to_owned());
        } else {
            s.wt_deep.finishing = false;
        }
    }
}

fn commit_snap_session(s: &mut AppState, tx: &mut Tx) {
    let Some(mut snap) = s.snap_session.take() else {
        return;
    };
    commit_inline_text(&mut snap);
    if let Some(draft) = snap.draft.take() {
        snap.marks.push(draft);
    }
    // Remember the cropped pixel region so the sidebar's Repeat Area can re-snap it in 1 click.
    if matches!(
        snap.destination,
        SnapDestination::WalkthroughShot { shot_id: None, .. }
    ) && snap.has_selection
        && let Some(ink) = &s.ink_session
    {
        let fw = snap.original_frame.width as f32;
        let fh = snap.original_frame.height as f32;
        let rect = Rect::new(
            (snap.selection[0] * fw).round() as i32,
            (snap.selection[1] * fh).round() as i32,
            (snap.selection[2] * fw).round().max(8.0) as i32,
            (snap.selection[3] * fh).round().max(8.0) as i32,
        );
        ink.live
            .record_last_region(s.wt_deep.snap_selected_display, rect);
    }
    let meeting_target = s.wt_deep.snap_meeting_target.take();
    let composited = snap.export_composited();
    let summary = snap.markup_summary();
    let png_url = composited.to_png_data_url();

    if let Some(b) = s.backend.clone() {
        if let SnapDestination::WalkthroughShot { walkthrough_id, .. } = &snap.destination
            && s.is_recording_walkthrough(walkthrough_id)
        {
            s.wt_deep.saving_snap_for = Some(walkthrough_id.clone());
        }
        match (&snap.destination, png_url) {
            (_, Ok(url)) => {
                if let SnapDestination::MeetingScreenshot { meeting_id } = &snap.destination {
                    let key = format!("mtg-shot-{}", s.meeting_extra.screenshots.len() + 1);
                    s.media.insert(key.clone(), composited);
                    s.meeting_extra
                        .screenshots
                        .push((key, format!("Captured snapshot ({meeting_id})")));
                }
                b.close_snap(Some(snap.destination), Some(url), summary, meeting_target);
            }
            (_, Err(err)) => {
                if let SnapDestination::WalkthroughShot { walkthrough_id, .. } = &snap.destination {
                    saved(s, walkthrough_id, false);
                }
                b.close_snap(None, None, String::new(), meeting_target);
                s.toast(err, ToastTone::Danger, tx);
            }
        }
        close(s);
        return;
    }

    // Offline / demo mode fallback
    match snap.destination {
        SnapDestination::WalkthroughShot {
            shot_id: Some(shot_id),
            ..
        } => {
            s.media.insert(shot_id, composited);
            s.toast(
                "Updated walkthrough screenshot markup",
                ToastTone::Success,
                tx,
            );
        }
        SnapDestination::WalkthroughShot { shot_id: None, .. } => {
            s.media.insert("shot-new", composited);
            s.toast("Snapped new walkthrough step", ToastTone::Success, tx);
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
