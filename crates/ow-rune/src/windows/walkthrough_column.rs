//! Floating edge-docked Walkthrough Capture Column (`328x648`).
//!
//! Best-of-3 streamlined layout:
//! - Header owns `Pause` / `Resume` and `Minimize` (plus a `Draw` fallback only if the top bar
//!   was closed).
//! - Destructive `Discard` is safely revealed inside the Paused banner (preventing misclicks next
//!   to `Done`).
//! - Older steps fold cleanly to a single clickable line; the newest step stays expanded with a
//!   click-to-annotate thumbnail, `Repeat area` (when a region is available), and `Undo`.
//! - Footer shrinks from 9 buttons across 3 rows to 1 crisp row: `Done · <destination> ▾`
//!   (plus `Hold Auto` in Auto Mode, or a fallback `Snap` only if the top bar is closed).

use crate::app_models::{SnapDestination, SnapSessionState};
use crate::icons;
use crate::media::make_demo_screenshot;
use crate::state::{AppState, ToastTone};
use crate::state_walkthrough::{PinnedDeliveryTarget, copy_format_label, parse_snap_mode};
use crate::theme::{Theme, blend, font};
use crate::widgets::{badge, danger_button, divider, fmt_clock, icon_button, pill_button};
use ow_automation::actions::walkthrough::Destination as WalkthroughSendDestination;
use ow_walkthrough::desktop::LiveBoardEdit;
use rune::{
    Color, Cursor, Cx, El, ScrollSpec, Shape, SharedWindowSpec, SurfaceFit, Tx, WindowOptions,
    canvas_with, col, el, icon, row, text,
};

const COL_SIZE: (f32, f32) = (328.0, 648.0);

// Keep the fixed action rows above the taskbar and give remaining space to the shot list.
fn column_layout(origin: (i32, i32), area: (u32, u32), scale: f64) -> ((f32, f32), (i32, i32)) {
    let scale = scale.max(0.5);
    let width = f64::from(area.0) / scale;
    let height = f64::from(area.1) / scale;
    let w = COL_SIZE.0.min(width as f32);
    let h = COL_SIZE
        .1
        .min((height as f32 - 36.0).max(460.0))
        .min(height as f32);
    let x = (width - f64::from(w) - 18.0).max(0.0);
    let y = ((height - f64::from(h)) / 2.0).max(0.0);
    (
        (w, h),
        (
            origin.0 + (x * scale).round() as i32,
            origin.1 + (y * scale).round() as i32,
        ),
    )
}

pub fn open(s: &mut AppState, tx: &mut Tx) {
    if rune::is_headless() {
        return;
    }
    if s.walkthrough_column_window
        .as_ref()
        .is_some_and(|w| !w.is_closed())
    {
        return;
    }
    s.walkthrough_column_window = None;
    let mut options = WindowOptions::default()
        .transparent(true)
        .borderless(true)
        .always_on_top(true)
        .resizable(false)
        .min_size((312.0, 460.0))
        .linux(|l| l.skip_taskbar(true))
        .windows(|w| {
            w.tool_window(true)
                .skip_taskbar(true)
                .no_activate(true)
                .undecorated_shadow(false)
        });

    let displays = rune::displays();
    let mut size = COL_SIZE;
    if let Some(d) = displays.iter().find(|d| d.primary).or(displays.first()) {
        let (origin, area) = d.work_area();
        let (fitted, position) = column_layout(origin, area, d.scale);
        size = fitted;
        options = options.position(position).min_size(size);
    }

    let handle = tx.open_shared_window(
        SharedWindowSpec::new(
            "walkthrough-column",
            "RustyWhisper Walkthrough",
            size,
            window_view,
        )
        .options(options)
        .poll(crate::poll)
        .on_close(|s, _| {
            s.walkthrough_column_window = None;
            s.wt_deep.column_excluded_from_capture = None;
        })
        .open_inactive(),
    );
    let exclude = crate::windows::exclude_capture_tools(s);
    handle.set_exclude_from_capture(exclude);
    s.wt_deep.column_excluded_from_capture = Some(exclude);
    s.walkthrough_column_window = Some(handle);
}

pub fn close(s: &mut AppState) {
    if let Some(w) = s.walkthrough_column_window.take() {
        w.close();
    }
    s.wt_deep.column_excluded_from_capture = None;
}

pub fn sync_capture_visibility(s: &mut AppState) {
    let Some(handle) = s.walkthrough_column_window.as_ref() else {
        return;
    };
    let exclude = crate::windows::exclude_capture_tools(s);
    if s.wt_deep.column_excluded_from_capture != Some(exclude) {
        handle.set_exclude_from_capture(exclude);
        s.wt_deep.column_excluded_from_capture = Some(exclude);
    }
}

fn window_view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let t = crate::theme::theme_for_state(s, cx.system_dark());
    col()
        .key("wt-col-window-root")
        .w_full()
        .h_full()
        .padding(6.0)
        .child(column_card(s, &t).w_full().h_full())
}

fn agent_short_name(id: &str) -> &'static str {
    match id {
        "t3" => "T3 Code",
        "claude_code" => "Claude",
        "codex" => "Codex",
        "opencode" | "opencode_cli" => "OpenCode",
        _ => "Agent",
    }
}

fn short_copy_format_label(raw: &str) -> &'static str {
    match raw {
        "pdf" => "PDF",
        "agent_task" => "Agent",
        "both" => "PDF + MD",
        "markdown" => "MD",
        "docx" => "Word",
        _ => "PDF",
    }
}

fn default_done_label(s: &AppState, compact: bool) -> String {
    if let Some(dest) = &s.wt_deep.done_destination {
        format!("Done · {}", dest.label)
    } else {
        let fmt = short_copy_format_label(&s.settings.walkthrough_default_export);
        if compact {
            format!("Done · {fmt}")
        } else {
            format!("Done · Copy {fmt}")
        }
    }
}

/// Reusable Walkthrough Column surface (rendered both in the native docked window and in
/// headless visual verification scenes).
#[must_use]
pub fn column_card(s: &AppState, t: &Theme) -> El {
    let paused = s.walkthrough_paused;
    let note_held = s.walkthrough_ui.note_held;
    let detail = s.active_walkthrough.as_ref().or_else(|| {
        s.selected_walkthrough
            .as_ref()
            .filter(|_| s.backend.is_none())
    });
    let wt_id = detail.map(|d| d.id.clone()).unwrap_or_default();
    let auto = detail.map_or(s.walkthrough_ui.auto_mode, |d| d.auto_mode);
    let auto_held = s
        .ink_session
        .as_ref()
        .is_some_and(|ink| ink.live.auto_held());
    let has_toolbar = s.ink_session.is_some();
    let can_repeat_area = s
        .ink_session
        .as_ref()
        .is_some_and(|ink| ink.live.has_repeatable_region());
    let notes_enabled = detail.is_none_or(|d| d.notes_enabled) || s.backend.is_none();
    let shots = detail.map(|d| d.shots.as_slice()).unwrap_or(&[]);
    let shot_count = shots.len();
    let countdown = s.wt_deep.snap_countdown_secs;

    let status_dot = if paused || note_held {
        t.amber
    } else if auto && auto_held {
        t.accent_soft
    } else {
        t.green
    };

    let pause_wt_id = wt_id.clone();
    let mut header_right = row().gap(4.0).center_y();
    if !has_toolbar {
        header_right = header_right.child(
            icon_button(
                t,
                "wt-col-ink",
                "Open Drawing Bar",
                &icons::EDIT,
                t.muted,
                26.0,
            )
            .on_press(crate::pages::walkthrough::toggle_ink),
        );
    }
    header_right = header_right
        .child(
            row()
                .key("wt-col-pause")
                .role("button")
                .label(if paused {
                    "Resume walkthrough"
                } else {
                    "Pause walkthrough"
                })
                .help(if paused {
                    "Resume recording"
                } else {
                    "Pause recording (Discard is available while paused)"
                })
                .focusable(true)
                .cursor(Cursor::Pointer)
                .h(26.0)
                .px(8.0)
                .gap(4.0)
                .center()
                .radius(7.0)
                .fill(if paused { t.amber_wash } else { t.field })
                .border(
                    1.0,
                    if paused {
                        t.amber.alpha(0.55)
                    } else {
                        t.border
                    },
                )
                .hover_fill(if paused { t.amber_wash } else { t.hover })
                .on_press(move |s: &mut AppState| {
                    let next = !paused;
                    if !next {
                        s.walkthrough_ui.cancel_confirming = false;
                    }
                    if let Some(b) = s.backend.clone() {
                        b.pause_walkthrough(pause_wt_id.clone(), next);
                    } else {
                        s.walkthrough_paused = next;
                    }
                })
                .child(
                    icon(if paused { &icons::PLAY } else { &icons::PAUSE }, 12.0)
                        .color(if paused { t.amber_text } else { t.muted }),
                )
                .child(
                    text(if paused { "Resume" } else { "Pause" })
                        .font(font(11.0, 600.0))
                        .color(if paused { t.amber_text } else { t.text }),
                ),
        )
        .child(
            icon_button(
                t,
                "wt-col-hide",
                "Minimize Column",
                &icons::MINIMIZE,
                t.muted,
                26.0,
            )
            .on_press(|s: &mut AppState| close(s)),
        );

    let header = row()
        .key("wt-col-header")
        .window_drag()
        .w_full()
        .px(12.0)
        .py(9.0)
        .gap(6.0)
        .center_y()
        .justify_between()
        .child(
            row()
                .gap(7.0)
                .center_y()
                .child(el().size(8.5, 8.5).radius(4.25).fill(status_dot))
                .child(
                    text(if paused {
                        "Paused"
                    } else if auto && auto_held {
                        "Auto · Held"
                    } else if auto {
                        "Auto"
                    } else {
                        "Walkthrough"
                    })
                    .font(font(13.0, 650.0))
                    .color(t.text),
                )
                .child(badge(
                    fmt_clock(s.walkthrough_ui.elapsed_secs as u64),
                    t.muted,
                    t.field,
                )),
        )
        .child(header_right);

    // Live scrolling voice-tick bar strip + agent-note highlight
    let ticks_snapshot = s.walkthrough_ui.voice_ticks.clone();
    let tick_color = if paused {
        t.faint
    } else if note_held {
        t.amber
    } else {
        t.accent_soft
    };
    let mut voice_head = row().w_full().center_y().justify_between().child(
        row()
            .gap(6.0)
            .center_y()
            .child(badge(format!("#{}", shot_count + 1), t.accent_soft, t.tint))
            .child(
                text(if paused {
                    "Paused · Resume or Discard above"
                } else if note_held {
                    "Note for agent · excluded from doc"
                } else if auto && auto_held {
                    "Mic live · click-capture held"
                } else if auto {
                    "Auto · capturing clicks & ink"
                } else {
                    "Listening · Snap on toolbar"
                })
                .font(font(11.5, 550.0))
                .color(if note_held { t.amber_text } else { t.muted }),
            ),
    );

    if notes_enabled {
        let note_id = wt_id.clone();
        voice_head = voice_head.child(
            icon_button(
                t,
                "wt-col-note-toggle",
                "Toggle Agent Note",
                &icons::STICKY_NOTE,
                if note_held { t.amber } else { t.muted },
                24.0,
            )
            .on_press(move |s: &mut AppState| {
                if paused || s.wt_deep.finishing {
                    return;
                }
                let next = !s.walkthrough_ui.note_held;
                if let Some(b) = s.backend.clone() {
                    b.hold_walkthrough_note(note_id.clone(), next);
                } else {
                    s.walkthrough_ui.note_held = next;
                }
            }),
        );
    }

    let voice_strip = col()
        .key("wt-col-voice")
        .w_full()
        .px(11.0)
        .py(8.0)
        .gap(5.0)
        .radius(10.0)
        .fill(if note_held { t.amber_wash } else { t.field })
        .border(
            1.0,
            if note_held {
                t.amber.alpha(0.6)
            } else {
                t.border
            },
        )
        .child(voice_head)
        .child(
            canvas_with(move |_, _| {
                let mut sh = Shape::new();
                let bar_w = 3.0_f32;
                let step = 5.6_f32;
                let h = 20.0_f32;
                for (idx, &bh) in ticks_snapshot.iter().take(48).enumerate() {
                    let x = idx as f32 * step;
                    let y = (h - bh) * 0.5;
                    sh = sh.rounded_rect([x, y, bar_w, bh], 1.5, tick_color);
                }
                sh.view_box(274.0, h)
            })
            .w_full()
            .h(20.0)
            .a11y_hidden(),
        );

    // Live storyboard thumbnails: older steps fold to 1 line; latest step stays expanded with
    // click-to-annotate thumbnail, Repeat Area (when available), and Undo.
    let mut list = col().w_full().gap(6.0);
    if shots.is_empty() {
        list = list.child(
            col()
                .key("wt-col-empty-shots")
                .w_full()
                .py(26.0)
                .px(12.0)
                .center()
                .gap(6.0)
                .radius(10.0)
                .fill(t.field.alpha(0.6))
                .border(1.0, t.border)
                .child(icon(&icons::CAMERA, 20.0).color(t.faint))
                .child(
                    text("No steps snapped yet")
                        .font(font(12.5, 600.0))
                        .color(t.muted),
                )
                .child(
                    text(if auto {
                        "Talk through your workflow — clicks and drawings capture automatically."
                    } else {
                        "Talk through your workflow and press Snap on the top bar (or your shortcut)."
                    })
                    .font(font(11.5, 400.0).lh(16.0))
                    .color(t.faint)
                    .wrap()
                    .w_full(),
                ),
        );
    } else {
        for (idx, shot) in shots.iter().enumerate() {
            let is_latest = idx + 1 == shot_count;
            let is_expanded =
                is_latest || s.wt_deep.expanded_live_shot_id.as_deref() == Some(shot.id.as_str());
            let sid = shot.id.clone();
            let title_text = if shot.title.trim().is_empty()
                || shot.title == format!("Step {}", shot.step_number)
            {
                if !shot.window_title.trim().is_empty() && shot.window_title != "Desktop Capture" {
                    shot.window_title.clone()
                } else {
                    fmt_clock(shot.timestamp_sec as u64)
                }
            } else {
                shot.title.clone()
            };

            if !is_expanded {
                let sid_toggle = sid.clone();
                let sid_rm = sid.clone();
                let wid_rm = wt_id.clone();
                list = list.child(
                    row()
                        .key(format!("wt-col-shot-{}", shot.id))
                        .role("button")
                        .label(format!("Expand step {}: {title_text}", shot.step_number))
                        .focusable(true)
                        .cursor(Cursor::Pointer)
                        .w_full()
                        .px(9.0)
                        .py(6.0)
                        .gap(7.0)
                        .center_y()
                        .radius(9.0)
                        .fill(t.field)
                        .border(1.0, t.border)
                        .hover_fill(t.hover)
                        .on_press(move |s: &mut AppState| {
                            s.wt_deep.expanded_live_shot_id = Some(sid_toggle.clone());
                        })
                        .child(badge(
                            format!("{}", shot.step_number),
                            Color::WHITE,
                            t.accent,
                        ))
                        .child(
                            text(title_text)
                                .font(font(11.5, 560.0))
                                .color(t.text)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(
                            text(fmt_clock(shot.timestamp_sec as u64))
                                .font(font(10.5, 450.0))
                                .color(t.faint),
                        )
                        .child(
                            icon_button(
                                t,
                                format!("wt-col-rm-{sid}"),
                                "Remove Step",
                                &icons::X,
                                t.red_text,
                                20.0,
                            )
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.edit_walkthrough_board(
                                        wid_rm.clone(),
                                        LiveBoardEdit::Remove {
                                            shot_id: sid_rm.clone(),
                                        },
                                    );
                                }
                            }),
                        ),
                );
                continue;
            }

            let sid_up = sid.clone();
            let sid_dn = sid.clone();
            let sid_rm = sid.clone();
            let sid_edit = sid.clone();
            let sid_thumb = sid.clone();
            let wid_up = wt_id.clone();
            let wid_dn = wt_id.clone();
            let wid_rm = wt_id.clone();
            let wid_edit = wt_id.clone();
            let wid_thumb = wt_id.clone();
            let undo_wt_id = wt_id.clone();

            let thumb_inner = if let Some(px) = s.media.pixels(&shot.id) {
                el().w_full()
                    .h(92.0)
                    .radius(8.0)
                    .pixels_fit(px, SurfaceFit::Fit)
                    .border(1.0, t.border)
            } else {
                el().w_full()
                    .h(70.0)
                    .radius(8.0)
                    .center()
                    .fill(t.bg)
                    .border(1.0, t.border)
                    .child(icon(&icons::CAMERA, 18.0).color(t.faint))
            };
            let thumb_el = el()
                .key(format!("wt-col-thumb-{sid}"))
                .role("button")
                .label(format!("Annotate step {}", shot.step_number))
                .help("Click to annotate screenshot")
                .focusable(true)
                .cursor(Cursor::Pointer)
                .w_full()
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    crate::bridge_walkthrough::annotate_shot(s, tx, &wid_thumb, &sid_thumb);
                })
                .child(thumb_inner);

            let mut card_tools = row().gap(2.0).center_y();
            if !is_latest {
                card_tools = card_tools
                    .child(
                        icon_button(
                            t,
                            format!("wt-col-up-{sid}"),
                            "Move Up",
                            &icons::ARROW_UP,
                            if idx == 0 { t.faint } else { t.muted },
                            22.0,
                        )
                        .on_press(move |s: &mut AppState| {
                            if idx > 0
                                && let Some(b) = s.backend.clone()
                            {
                                b.edit_walkthrough_board(
                                    wid_up.clone(),
                                    LiveBoardEdit::Up {
                                        shot_id: sid_up.clone(),
                                    },
                                );
                            }
                        }),
                    )
                    .child(
                        icon_button(
                            t,
                            format!("wt-col-dn-{sid}"),
                            "Move Down",
                            &icons::ARROW_DOWN,
                            t.muted,
                            22.0,
                        )
                        .on_press(move |s: &mut AppState| {
                            if idx + 1 < shot_count
                                && let Some(b) = s.backend.clone()
                            {
                                b.edit_walkthrough_board(
                                    wid_dn.clone(),
                                    LiveBoardEdit::Down {
                                        shot_id: sid_dn.clone(),
                                    },
                                );
                            }
                        }),
                    )
                    .child(
                        icon_button(
                            t,
                            format!("wt-col-fold-{sid}"),
                            "Collapse Step",
                            &icons::CHEVRON_UP,
                            t.muted,
                            22.0,
                        )
                        .on_press(|s: &mut AppState| s.wt_deep.expanded_live_shot_id = None),
                    );
            } else {
                card_tools = card_tools.child(
                    icon_button(
                        t,
                        format!("wt-col-edit-{sid}"),
                        "Annotate Screenshot",
                        &icons::EDIT,
                        t.accent_soft,
                        22.0,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        crate::bridge_walkthrough::annotate_shot(s, tx, &wid_edit, &sid_edit);
                    }),
                );
            }
            card_tools = card_tools.child(
                icon_button(
                    t,
                    format!("wt-col-rm-{sid}"),
                    "Remove Step",
                    &icons::X,
                    t.red_text,
                    22.0,
                )
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.edit_walkthrough_board(
                            wid_rm.clone(),
                            LiveBoardEdit::Remove {
                                shot_id: sid_rm.clone(),
                            },
                        );
                    }
                }),
            );

            let mut shot_card = col()
                .key(format!("wt-col-shot-open-{}", shot.id))
                .w_full()
                .padding(9.0)
                .gap(6.0)
                .radius(10.0)
                .fill(t.field)
                .border(1.0, if is_latest { t.border_strong } else { t.border })
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(badge(
                                    format!("Step {}", shot.step_number),
                                    Color::WHITE,
                                    t.accent,
                                ))
                                .child(
                                    text(title_text)
                                        .font(font(12.0, 600.0))
                                        .color(t.text)
                                        .truncate()
                                        .max_w(122.0),
                                ),
                        )
                        .child(card_tools),
                )
                .child(thumb_el)
                .child(
                    text(if shot.narration.is_empty() {
                        "Click image to annotate · narration attaches automatically".to_string()
                    } else {
                        shot.narration.clone()
                    })
                    .font(font(11.0, 420.0).lh(15.0))
                    .color(t.muted)
                    .wrap()
                    .w_full(),
                );

            // Newest step carries Repeat Area (when a region is remembered) + Undo
            if is_latest {
                let mut latest_actions = row().w_full().pt(2.0).gap(6.0).center_y();
                if can_repeat_area {
                    latest_actions = latest_actions.child(
                        pill_button(
                            t,
                            "wt-col-repeat-area",
                            "Repeat area",
                            Some(&icons::CROP),
                            false,
                        )
                        .h(26.0)
                        .grow(1.0)
                        .help("Capture the same area again in one click")
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if paused || s.wt_deep.finishing {
                                return;
                            }
                            if !crate::windows::ink::repeat_area(s, tx) {
                                s.toast(
                                    "Previous capture area is no longer available on this display.",
                                    ToastTone::Warning,
                                    tx,
                                );
                            }
                        }),
                    );
                }
                latest_actions = latest_actions.child(
                    pill_button(t, "wt-col-undo-shot", "Undo", Some(&icons::UNDO), false)
                        .h(26.0)
                        .help("Undo last capture")
                        .on_press(move |s: &mut AppState| {
                            if !s.wt_deep.finishing
                                && let Some(b) = s.backend.clone()
                            {
                                b.edit_walkthrough_board(undo_wt_id.clone(), LiveBoardEdit::Undo);
                            }
                        }),
                );
                shot_card = shot_card.child(divider(t)).child(latest_actions);
            }

            list = list.child(shot_card);
        }
    }

    // Streamlined 1-row footer:
    // - Auto Mode: `[Hold Auto]` + `[Done · <dest> | ▾]`
    // - Manual Mode: `[Done · <dest> | ▾]` (plus fallback `[Snap]` only if top toolbar was closed)
    let snap_wt_id = wt_id.clone();
    let finish_wt_id = wt_id.clone();
    let compact_footer = auto || !has_toolbar;
    let done_label = if s.wt_deep.finishing {
        "Finishing…".to_owned()
    } else {
        default_done_label(s, compact_footer)
    };

    let done_split = row()
        .key("wt-col-done-split")
        .grow(1.0)
        .min_w(0.0)
        .child(
            row()
                .key("wt-col-finish")
                .role("button")
                .label(done_label.clone())
                .focusable(true)
                .cursor(Cursor::Pointer)
                .grow(1.0)
                .min_w(0.0)
                .h(36.0)
                .pl(10.0)
                .pr(6.0)
                .gap(5.0)
                .center()
                .corners([9.0, 0.0, 0.0, 9.0])
                .fill(t.accent)
                .hover_brightness(1.08)
                .press_brightness(0.92)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    crate::pages::walkthrough::finish_walkthrough(s, finish_wt_id.clone(), tx);
                    if s.backend.is_none() {
                        s.toast("Walkthrough saved", ToastTone::Success, tx);
                    }
                })
                .child(icon(&icons::CHECK, 14.0).color(Color::WHITE))
                .child(
                    text(done_label)
                        .font(font(12.5, 640.0))
                        .color(Color::WHITE)
                        .truncate(),
                ),
        )
        .child(
            el().w(1.0)
                .h(36.0)
                .fill(blend(t.accent, Color::WHITE, 0.25)),
        )
        .child(
            el().key("wt-col-done-menu")
                .role("button")
                .label("Choose where Done delivers")
                .help("Pick copy format or coding agent / T3 thread to deliver to on Done")
                .focusable(true)
                .cursor(Cursor::Pointer)
                .w(28.0)
                .h(36.0)
                .center()
                .corners([0.0, 9.0, 9.0, 0.0])
                .fill(t.accent)
                .hover_brightness(1.08)
                .press_brightness(0.92)
                .on_press(|s: &mut AppState| {
                    s.wt_deep.done_delivery_open = !s.wt_deep.done_delivery_open;
                    if s.wt_deep.done_delivery_open
                        && let Some(b) = s.backend.clone()
                    {
                        s.wt_deep.send_loading_options = true;
                        b.open_walkthrough_send_picker();
                    }
                })
                .child(
                    icon(
                        if s.wt_deep.done_delivery_open {
                            &icons::CHEVRON_DOWN
                        } else {
                            &icons::CHEVRON_UP
                        },
                        13.0,
                    )
                    .color(Color::WHITE),
                ),
        );

    let mut action_row = row().w_full().gap(6.0).center_y();
    if auto {
        action_row = action_row.child(
            pill_button(
                t,
                "wt-col-hold-auto",
                if auto_held {
                    "Resume Auto"
                } else {
                    "Hold Auto"
                },
                Some(if auto_held {
                    &icons::PLAY
                } else {
                    &icons::PAUSE
                }),
                auto_held,
            )
            .px(10.0)
            .h(36.0)
            .help("Pause automatic click-capture while keeping your microphone live")
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if let Some(ink) = &s.ink_session {
                    ink.live.set_auto_held(!auto_held);
                    tx.wake_after(std::time::Duration::ZERO);
                }
            }),
        );
    } else if !has_toolbar {
        // Safety fallback if the top toolbar was closed in Manual Mode.
        action_row = action_row.child(
            pill_button(
                t,
                "wt-col-snap",
                if countdown > 0 {
                    format!("{countdown}s ×")
                } else {
                    "Snap".to_owned()
                },
                Some(if countdown > 0 {
                    &icons::CLOCK
                } else {
                    &icons::CAMERA
                }),
                false,
            )
            .h(36.0)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if paused || s.wt_deep.finishing {
                    return;
                }
                if s.wt_deep.snap_countdown_secs > 0 {
                    if let Some(b) = s.backend.clone() {
                        b.cancel_snap_countdown(snap_wt_id.clone());
                    } else {
                        s.wt_deep.snap_countdown_secs = 0;
                    }
                    return;
                }
                if let Some(b) = s.backend.clone() {
                    let mode = parse_snap_mode(&s.walkthrough_ui.snap_mode);
                    b.request_walkthrough_snap(snap_wt_id.clone(), Some(mode));
                } else {
                    let frame = make_demo_screenshot(1, 1280, 800);
                    s.snap_session = Some(SnapSessionState::new(
                        SnapDestination::WalkthroughShot {
                            walkthrough_id: snap_wt_id.clone(),
                            shot_id: None,
                        },
                        frame,
                        false,
                    ));
                    crate::windows::snap::open(s, tx);
                }
            }),
        );
    }
    action_row = action_row.child(done_split);

    let mut footer = col().w_full().px(12.0).py(10.0).gap(8.0);
    if s.wt_deep.done_delivery_open {
        footer = footer.child(done_delivery_drawer(s, t));
    }
    footer = footer.child(action_row);

    let mut card_col = col()
        .key("wt-col-card")
        .radius(16.0)
        .continuous_corners()
        .fill(t.surface)
        .border(1.0, t.border_strong)
        .shadow(14.0, 36.0, t.shadow)
        .child(header)
        .child(divider(t).key("wt-col-div-1"));

    // Safety-gated Discard revealed only while Paused (Astra pattern)
    if paused {
        let cancel_wt_id = wt_id.clone();
        let pause_banner = if s.walkthrough_ui.cancel_confirming {
            row()
                .key("wt-col-discard-confirm")
                .mx(10.0)
                .mt(8.0)
                .px(10.0)
                .py(7.0)
                .gap(6.0)
                .center_y()
                .justify_between()
                .radius(9.0)
                .fill(t.red_wash)
                .border(1.0, t.red.alpha(0.5))
                .child(
                    text("Discard recording?")
                        .font(font(11.5, 600.0))
                        .color(t.red_text),
                )
                .child(
                    row()
                        .gap(5.0)
                        .child(
                            pill_button(t, "wt-col-keep", "Keep", None, false)
                                .h(24.0)
                                .on_press(|s: &mut AppState| {
                                    s.walkthrough_ui.cancel_confirming = false;
                                }),
                        )
                        .child(
                            danger_button(t, "wt-col-discard", "Discard", Some(&icons::TRASH))
                                .h(24.0)
                                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                    if let Some(b) = s.backend.clone() {
                                        b.cancel_walkthrough(cancel_wt_id.clone());
                                    } else {
                                        s.walkthrough_recording = false;
                                        s.walkthrough_paused = false;
                                        s.walkthrough_ui.cancel_confirming = false;
                                        s.toast("Walkthrough discarded", ToastTone::Info, tx);
                                    }
                                }),
                        ),
                )
        } else {
            row()
                .key("wt-col-paused-banner")
                .mx(10.0)
                .mt(8.0)
                .px(10.0)
                .py(7.0)
                .gap(6.0)
                .center_y()
                .justify_between()
                .radius(9.0)
                .fill(t.amber_wash)
                .border(1.0, t.amber.alpha(0.45))
                .child(
                    text("Recording paused")
                        .font(font(11.5, 600.0))
                        .color(t.amber_text),
                )
                .child(
                    danger_button(t, "wt-col-cancel", "Discard…", Some(&icons::TRASH))
                        .h(24.0)
                        .on_press(|s: &mut AppState| {
                            s.walkthrough_ui.cancel_confirming = true;
                        }),
                )
        };
        card_col = card_col.child(pause_banner);
    }

    card_col = card_col.child(
        col()
            .key("wt-col-voice-wrap")
            .w_full()
            .px(10.0)
            .pt(10.0)
            .child(voice_strip),
    );

    if let Some(job) = &s.wt_deep.writing_job {
        let cancel_id = job.id.clone();
        let cancel_op = job.operation.clone();
        let stopping = job.stopping;
        card_col = card_col.child(
            row()
                .key("wt-col-writing-job")
                .mx(10.0)
                .mt(8.0)
                .px(10.0)
                .py(7.0)
                .gap(7.0)
                .center_y()
                .radius(9.0)
                .fill(t.purple_wash)
                .border(1.0, t.purple.alpha(0.45))
                .child(icon(&icons::WAND_SPARKLES, 13.0).color(t.purple))
                .child(
                    text(crate::state_walkthrough::writing_label(job))
                        .font(font(11.5, 550.0))
                        .color(t.purple_text)
                        .truncate()
                        .grow(1.0),
                )
                .child(if !stopping {
                    icon_button(
                        t,
                        "wt-col-cancel-wu",
                        "Cancel write-up",
                        &icons::X,
                        t.purple_text,
                        22.0,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.cancel_walkthrough_writeup(cancel_id.clone(), cancel_op.clone());
                        }
                    })
                } else {
                    el().key("wt-col-stopping-ph")
                }),
        );
    } else if let Some(label) = &s.walkthrough_ui.writing_label {
        card_col = card_col.child(
            row()
                .key("wt-col-writing-lbl")
                .mx(10.0)
                .mt(8.0)
                .px(10.0)
                .py(7.0)
                .gap(7.0)
                .center_y()
                .radius(9.0)
                .fill(t.purple_wash)
                .border(1.0, t.purple.alpha(0.45))
                .child(icon(&icons::WAND_SPARKLES, 13.0).color(t.purple))
                .child(
                    text(label.clone())
                        .font(font(11.5, 550.0))
                        .color(t.purple_text)
                        .truncate()
                        .grow(1.0),
                ),
        );
    }

    card_col
        .child(
            col()
                .key("wt-col-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(10.0)
                .py(8.0)
                .scroll(ScrollSpec::default())
                .child(list),
        )
        .child(divider(t).key("wt-col-div-2"))
        .child(footer.key("wt-col-footer"))
}

/// Inline destination picker above the `Done` split button: choose default clipboard copy or
/// an open T3 Code thread / coding agent so `Done` delivers in one click.
fn done_delivery_drawer(s: &AppState, t: &Theme) -> El {
    let default_fmt = copy_format_label(&s.settings.walkthrough_default_export);
    let default_active = s.wt_deep.done_destination.is_none();

    let mut drawer = col()
        .key("wt-col-done-drawer")
        .w_full()
        .max_h(168.0)
        .padding(8.0)
        .gap(5.0)
        .radius(10.0)
        .fill(t.field)
        .border(1.0, t.border_strong)
        .scroll(ScrollSpec::default())
        .child(
            text("Deliver on Done")
                .font(font(10.0, 700.0))
                .color(t.faint),
        )
        .child(
            pill_button(
                t,
                "wt-col-dest-default",
                format!("Copy {default_fmt} (default)"),
                Some(&icons::COPY),
                default_active,
            )
            .w_full()
            .h(28.0)
            .on_press(|s: &mut AppState| {
                s.wt_deep.done_destination = None;
                s.wt_deep.done_delivery_open = false;
            }),
        );

    if let Some(last) = &s.wt_deep.last_sent_target {
        let picked = last.clone();
        let active = s.wt_deep.done_destination.as_ref() == Some(last);
        drawer = drawer.child(
            pill_button(
                t,
                "wt-col-dest-last",
                format!("Send · {}", last.label),
                Some(&icons::SEND),
                active,
            )
            .w_full()
            .h(28.0)
            .on_press(move |s: &mut AppState| {
                s.wt_deep.done_destination = Some(picked.clone());
                s.wt_deep.done_delivery_open = false;
            }),
        );
    }

    for thread in s.wt_deep.send_threads.iter().take(4) {
        let target = PinnedDeliveryTarget {
            label: format!("T3 · {}", thread.title),
            display_name: "T3 Code".to_owned(),
            destination: WalkthroughSendDestination {
                target: "t3".to_owned(),
                folder: thread.project.folder.clone(),
                thread_id: thread.id.clone(),
                thread_title: thread.title.clone(),
                remember: false,
            },
        };
        let active = s.wt_deep.done_destination.as_ref() == Some(&target);
        let title = format!("{} · {}", thread.title, thread.project.title);
        drawer = drawer.child(
            pill_button(
                t,
                format!("wt-col-dest-t3-{}", thread.id),
                title,
                Some(&icons::SEND),
                active,
            )
            .w_full()
            .h(28.0)
            .on_press(move |s: &mut AppState| {
                s.wt_deep.done_destination = Some(target.clone());
                s.wt_deep.done_delivery_open = false;
            }),
        );
    }

    if let Some(opts) = &s.walkthrough_ui.send_options
        && let Some(folder) = opts
            .recent_folders
            .first()
            .or_else(|| opts.projects.first().map(|p| &p.folder))
    {
        let folder_name = std::path::Path::new(folder)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(folder);
        for ag in opts.agents.iter().take(3) {
            let short = agent_short_name(ag);
            let target = PinnedDeliveryTarget {
                label: format!("{short} · {folder_name}"),
                display_name: short.to_owned(),
                destination: WalkthroughSendDestination {
                    target: ag.clone(),
                    folder: folder.clone(),
                    thread_id: String::new(),
                    thread_title: String::new(),
                    remember: false,
                },
            };
            let active = s.wt_deep.done_destination.as_ref() == Some(&target);
            drawer = drawer.child(
                pill_button(
                    t,
                    format!("wt-col-dest-ag-{ag}"),
                    format!("{short} · {folder_name}"),
                    Some(&icons::TERMINAL),
                    active,
                )
                .w_full()
                .h(28.0)
                .on_press(move |s: &mut AppState| {
                    s.wt_deep.done_destination = Some(target.clone());
                    s.wt_deep.done_delivery_open = false;
                }),
            );
        }
    } else if s.wt_deep.send_loading_options {
        drawer = drawer.child(
            text("Looking for open threads & agents…")
                .font(font(10.5, 430.0))
                .color(t.muted),
        );
    }

    drawer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floating_column_fits_scaled_work_area() {
        for (height, scale) in [(1080, 1.0), (728, 1.25), (680, 1.5), (848, 2.0)] {
            let ((w, h), (x, y)) = column_layout((-1366, 40), (1366, height), scale);
            assert!(x >= -1366 && y >= 40);
            assert!(x + (f64::from(w) * scale).round() as i32 <= 0);
            assert!(y + (f64::from(h) * scale).round() as i32 <= 40 + height as i32);
        }
    }

    #[test]
    fn done_label_compacts_when_sharing_footer_row() {
        let mut s = AppState::new_with_backend(None, true);
        s.settings.walkthrough_default_export = "agent_task".into();
        assert_eq!(default_done_label(&s, true), "Done · Agent");
        assert_eq!(default_done_label(&s, false), "Done · Copy Agent");

        s.settings.walkthrough_default_export = "both".into();
        assert_eq!(default_done_label(&s, true), "Done · PDF + MD");
        assert_eq!(default_done_label(&s, false), "Done · Copy PDF + MD");
    }

    #[test]
    fn capture_exclusion_respects_developer_capture_own_windows() {
        let mut s = AppState::new_with_backend(None, true);
        assert!(crate::windows::exclude_capture_tools(&s));

        s.settings.developer_mode = true;
        s.set_deep.core.insert(
            "developer_capture_own_windows".into(),
            serde_json::json!(true),
        );
        assert!(!crate::windows::exclude_capture_tools(&s));

        s.settings.developer_mode = false;
        assert!(crate::windows::exclude_capture_tools(&s));
    }
}
