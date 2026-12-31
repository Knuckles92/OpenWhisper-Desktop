//! Floating edge-docked Walkthrough Capture Column (`328x648`), mirroring
//! `ui/src/components/WalkthroughColumn.tsx` with native GPU voice-tick bars, live PNG
//! screenshot thumbnails, split Snap Mode controls (`Region`/`Window`/`Screen`/`Delayed`) with
//! cancellable countdown (`cancel_snap_countdown`), live Undo (`LiveBoardEdit::Undo`),
//! Cancel -> Keep/Discard confirmation, cancellable AI Write-up status banner, real interactive
//! `finish_walkthrough`, and backend-synced Live Ink overlay launch.

use crate::app_models::{InkSessionState, SnapDestination, SnapSessionState};
use crate::icons;
use crate::media::make_demo_screenshot;
use crate::state::{AppState, ToastTone};
use crate::theme::{Theme, font};
use crate::widgets::{badge, danger_button, divider, fmt_clock, icon_button, pill_button};
use ow_core::WalkthroughSnapMode;
use ow_walkthrough::desktop::LiveBoardEdit;
use rune::{
    Color, Cx, El, ScrollSpec, Shape, SharedWindowSpec, SurfaceFit, Tx, WindowOptions, canvas_with,
    col, el, icon, row, text,
};

const COL_SIZE: (f32, f32) = (328.0, 648.0);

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
    if let Some(d) = displays.iter().find(|d| d.primary).or(displays.first()) {
        let (work_origin, work_size) = d.work_area();
        let w = (f64::from(COL_SIZE.0) * d.scale).round() as i32;
        let h = (f64::from(COL_SIZE.1) * d.scale).round() as i32;
        let margin = (18.0 * d.scale).round() as i32;
        let x = work_origin.0 + work_size.0 as i32 - w - margin;
        let y = work_origin.1 + ((work_size.1 as i32 - h) / 2).max(margin);
        options = options.position((x, y));
    }

    let handle = tx.open_shared_window(
        SharedWindowSpec::new(
            "walkthrough-column",
            "RustyWhisper Walkthrough",
            COL_SIZE,
            window_view,
        )
        .options(options)
        .poll(crate::poll)
        .on_close(|s, _| {
            s.walkthrough_column_window = None;
        })
        .open_inactive(),
    );
    handle.set_exclude_from_capture(true);
    s.walkthrough_column_window = Some(handle);
}

pub fn close(s: &mut AppState) {
    if let Some(w) = s.walkthrough_column_window.take() {
        w.close();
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

fn parse_snap_mode(mode: &str) -> WalkthroughSnapMode {
    match mode {
        "window" => WalkthroughSnapMode::Window,
        "screen" | "full" => WalkthroughSnapMode::Screen,
        "delayed" => WalkthroughSnapMode::Delayed,
        _ => WalkthroughSnapMode::Region,
    }
}

/// Reusable Walkthrough Column surface (rendered both in the native docked window and in
/// headless visual verification scenes).
#[must_use]
pub fn column_card(s: &AppState, t: &Theme) -> El {
    let paused = s.walkthrough_paused;
    let note_held = s.walkthrough_ui.note_held;
    let detail = s
        .active_walkthrough
        .as_ref()
        .or(s.selected_walkthrough.as_ref());
    let wt_id = detail.map(|d| d.id.clone()).unwrap_or_default();
    let notes_enabled = detail.is_none_or(|d| d.notes_enabled) || s.backend.is_none();
    let shots = detail.map(|d| d.shots.as_slice()).unwrap_or(&[]);
    let shot_count = shots.len();
    let countdown = s.wt_deep.snap_countdown_secs;

    let status_dot = if paused || note_held {
        t.amber
    } else {
        t.green
    };

    let header = row()
        .key("wt-col-header")
        .window_drag()
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(el().size(9.0, 9.0).radius(4.5).fill(status_dot))
                .child(
                    text(if paused {
                        "Paused"
                    } else if s.walkthrough_ui.auto_mode {
                        "Auto Capture"
                    } else {
                        "Walkthrough"
                    })
                    .font(font(13.5, 650.0))
                    .color(t.text),
                )
                .child(badge(
                    fmt_clock(s.walkthrough_ui.elapsed_secs as u64),
                    t.muted,
                    t.field,
                )),
        )
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child({
                    let ink_wt_id = wt_id.clone();
                    icon_button(
                        t,
                        "wt-col-ink",
                        "Toggle Live Ink Drawing",
                        &icons::EDIT,
                        if s.ink_session.is_some() {
                            t.accent_soft
                        } else {
                            t.muted
                        },
                        28.0,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if s.ink_session.is_some() {
                            s.ink_session = None;
                            crate::windows::ink::close(s);
                        } else if let Some(b) = s.backend.clone() {
                            b.open_live_ink_session(
                                ink_wt_id.clone(),
                                s.walkthrough_ui.auto_mode,
                                s.walkthrough_ui.capture_delay_secs,
                            );
                        } else {
                            s.ink_session = Some(InkSessionState::new(
                                ink_wt_id.clone(),
                                s.walkthrough_ui.auto_mode,
                                s.walkthrough_ui.capture_delay_secs,
                            ));
                            crate::windows::ink::open(s, tx);
                        }
                    })
                })
                .child(
                    icon_button(
                        t,
                        "wt-col-hide",
                        "Minimize Column",
                        &icons::MINIMIZE,
                        t.muted,
                        28.0,
                    )
                    .on_press(|s: &mut AppState| close(s)),
                ),
        );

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
                    "Paused · Resume to narrate"
                } else if note_held {
                    "Note for agent · excluded from doc"
                } else if s.walkthrough_ui.auto_mode {
                    "Auto Mode · capturing clicks & ink"
                } else {
                    "Listening… Snap to close step"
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
        .px(12.0)
        .py(9.0)
        .gap(6.0)
        .radius(11.0)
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
                let h = 22.0_f32;
                for (idx, &bh) in ticks_snapshot.iter().take(48).enumerate() {
                    let x = idx as f32 * step;
                    let y = (h - bh) * 0.5;
                    sh = sh.rounded_rect([x, y, bar_w, bh], 1.5, tick_color);
                }
                sh.view_box(274.0, h)
            })
            .w_full()
            .h(22.0)
            .a11y_hidden(),
        );

    // Live storyboard thumbnails list
    let mut list = col().w_full().gap(8.0);
    if shots.is_empty() {
        list = list.child(
            col()
                .key("wt-col-empty-shots")
                .w_full()
                .py(28.0)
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
                    text("Talk through your workflow and click Snap whenever you want to capture a screen step.")
                        .font(font(11.5, 400.0).lh(16.0))
                        .color(t.faint)
                        .wrap()
                        .w_full(),
                ),
        );
    } else {
        for (idx, shot) in shots.iter().enumerate() {
            let sid = shot.id.clone();
            let sid_up = sid.clone();
            let sid_dn = sid.clone();
            let sid_rm = sid.clone();
            let sid_edit = sid.clone();
            let wid_up = wt_id.clone();
            let wid_dn = wt_id.clone();
            let wid_rm = wt_id.clone();
            let wid_edit = wt_id.clone();
            let thumb_el = if let Some(px) = s.media.pixels(&shot.id) {
                el().w_full()
                    .h(92.0)
                    .radius(8.0)
                    .pixels_fit(px, SurfaceFit::Fit)
                    .border(1.0, t.border)
            } else {
                el().w_full()
                    .h(72.0)
                    .radius(8.0)
                    .center()
                    .fill(t.bg)
                    .border(1.0, t.border)
                    .child(icon(&icons::CAMERA, 18.0).color(t.faint))
            };

            list = list.child(
                col()
                    .key(format!("wt-col-shot-{}", shot.id))
                    .w_full()
                    .padding(9.0)
                    .gap(6.0)
                    .radius(10.0)
                    .fill(t.field)
                    .border(1.0, t.border)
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
                                        text(if shot.title.is_empty() {
                                            "Captured step".to_string()
                                        } else {
                                            shot.title.clone()
                                        })
                                        .font(font(12.0, 600.0))
                                        .color(t.text)
                                        .truncate()
                                        .max_w(118.0),
                                    ),
                            )
                            .child(
                                row()
                                    .gap(2.0)
                                    .child(
                                        icon_button(
                                            t,
                                            format!("wt-col-edit-{sid}"),
                                            "Annotate Screenshot",
                                            &icons::EDIT,
                                            t.accent_soft,
                                            22.0,
                                        )
                                        .on_press(
                                            move |s: &mut AppState, tx: &mut Tx| {
                                                let frame = s
                                                    .media
                                                    .get(&sid_edit)
                                                    .cloned()
                                                    .unwrap_or_else(|| {
                                                        make_demo_screenshot(idx as u8, 960, 600)
                                                    });
                                                s.snap_session = Some(SnapSessionState::new(
                                                    SnapDestination::WalkthroughShot {
                                                        walkthrough_id: wid_edit.clone(),
                                                        shot_id: Some(sid_edit.clone()),
                                                    },
                                                    frame,
                                                    true,
                                                ));
                                                crate::windows::snap::open(s, tx);
                                            },
                                        ),
                                    )
                                    .child(
                                        icon_button(
                                            t,
                                            format!("wt-col-up-{sid}"),
                                            "Move Up",
                                            &icons::ARROW_UP,
                                            if idx == 0 { t.faint } else { t.muted },
                                            22.0,
                                        )
                                        .on_press(
                                            move |s: &mut AppState| {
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
                                            },
                                        ),
                                    )
                                    .child(
                                        icon_button(
                                            t,
                                            format!("wt-col-dn-{sid}"),
                                            "Move Down",
                                            &icons::ARROW_DOWN,
                                            if idx + 1 >= shot_count {
                                                t.faint
                                            } else {
                                                t.muted
                                            },
                                            22.0,
                                        )
                                        .on_press(
                                            move |s: &mut AppState| {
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
                                            },
                                        ),
                                    )
                                    .child(
                                        icon_button(
                                            t,
                                            format!("wt-col-rm-{sid}"),
                                            "Remove Step",
                                            &icons::X,
                                            t.red_text,
                                            22.0,
                                        )
                                        .on_press(
                                            move |s: &mut AppState| {
                                                if let Some(b) = s.backend.clone() {
                                                    b.edit_walkthrough_board(
                                                        wid_rm.clone(),
                                                        LiveBoardEdit::Remove {
                                                            shot_id: sid_rm.clone(),
                                                        },
                                                    );
                                                }
                                            },
                                        ),
                                    ),
                            ),
                    )
                    .child(thumb_el)
                    .child(
                        text(if shot.narration.is_empty() {
                            "Narration will attach automatically…".to_string()
                        } else {
                            shot.narration.clone()
                        })
                        .font(font(11.5, 420.0).lh(15.5))
                        .color(t.muted)
                        .wrap()
                        .w_full(),
                    ),
            );
        }
    }

    // Snap mode selector (Region / Window / Screen / Delayed)
    let snap_mode_row = row()
        .w_full()
        .gap(4.0)
        .child(mode_chip(
            t,
            "region",
            "Region",
            &s.walkthrough_ui.snap_mode,
        ))
        .child(mode_chip(
            t,
            "window",
            "Window",
            &s.walkthrough_ui.snap_mode,
        ))
        .child(mode_chip(
            t,
            "screen",
            "Screen",
            &s.walkthrough_ui.snap_mode,
        ))
        .child(mode_chip(t, "delayed", "3s", &s.walkthrough_ui.snap_mode));

    let snap_wt_id = wt_id.clone();
    let undo_wt_id = wt_id.clone();
    let pause_wt_id = wt_id.clone();
    let cancel_wt_id = wt_id.clone();
    let finish_wt_id = wt_id;

    let mut snap_row = row().w_full().gap(6.0).child(
        pill_button(
            t,
            "wt-col-snap",
            if countdown > 0 {
                format!("Cancel · {countdown}s")
            } else {
                "Snap Step".to_owned()
            },
            Some(if countdown > 0 {
                &icons::CLOCK
            } else {
                &icons::CAMERA
            }),
            true,
        )
        .grow(1.0)
        .h(38.0)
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

    if shot_count > 0 && !s.walkthrough_ui.cancel_confirming {
        snap_row = snap_row.child(
            icon_button(
                t,
                "wt-col-undo-shot",
                "Undo last capture",
                &icons::UNDO,
                t.text,
                38.0,
            )
            .fill(t.field)
            .border(1.0, t.border)
            .on_press(move |s: &mut AppState| {
                if !s.wt_deep.finishing
                    && let Some(b) = s.backend.clone()
                {
                    b.edit_walkthrough_board(undo_wt_id.clone(), LiveBoardEdit::Undo);
                }
            }),
        );
    }

    let mut footer = col()
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .child(snap_mode_row)
        .child(snap_row);

    if s.walkthrough_ui.cancel_confirming {
        footer = footer.child(
            row()
                .w_full()
                .gap(6.0)
                .child(
                    pill_button(t, "wt-col-keep", "Keep", None, false)
                        .grow(1.0)
                        .on_press(|s: &mut AppState| s.walkthrough_ui.cancel_confirming = false),
                )
                .child(
                    danger_button(t, "wt-col-discard", "Discard", Some(&icons::TRASH))
                        .grow(1.0)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if let Some(b) = s.backend.clone() {
                                b.cancel_walkthrough(cancel_wt_id.clone());
                            } else {
                                s.walkthrough_recording = false;
                                s.walkthrough_ui.cancel_confirming = false;
                                s.toast("Walkthrough discarded", ToastTone::Info, tx);
                            }
                        }),
                ),
        );
    } else {
        footer = footer.child(
            row()
                .w_full()
                .gap(6.0)
                .child(
                    pill_button(
                        t,
                        "wt-col-pause",
                        if paused { "Resume" } else { "Pause" },
                        Some(if paused { &icons::PLAY } else { &icons::PAUSE }),
                        false,
                    )
                    .grow(1.0)
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.pause_walkthrough(pause_wt_id.clone(), !paused);
                        } else {
                            s.walkthrough_paused = !paused;
                        }
                    }),
                )
                .child(
                    danger_button(t, "wt-col-cancel", "Cancel", None)
                        .on_press(|s: &mut AppState| s.walkthrough_ui.cancel_confirming = true),
                )
                .child(
                    pill_button(
                        t,
                        "wt-col-finish",
                        if s.wt_deep.finishing {
                            "Finishing…"
                        } else {
                            "Finish"
                        },
                        Some(&icons::CHECK),
                        true,
                    )
                    .grow(1.0)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if s.wt_deep.finishing {
                            return;
                        }
                        if let Some(b) = s.backend.clone() {
                            s.wt_deep.finishing = true;
                            b.finish_walkthrough(finish_wt_id.clone());
                        } else {
                            s.walkthrough_recording = false;
                            s.toast("Walkthrough saved", ToastTone::Success, tx);
                        }
                    }),
                ),
        );
    }

    let mut card_col = col()
        .key("wt-col-card")
        .radius(16.0)
        .continuous_corners()
        .fill(t.surface)
        .border(1.0, t.border_strong)
        .shadow(14.0, 36.0, t.shadow)
        .child(header)
        .child(divider(t).key("wt-col-div-1"))
        .child(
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
                    text(if stopping {
                        "Stopping the write-up…"
                    } else {
                        "Writing your walkthrough…"
                    })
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
                .py(10.0)
                .scroll(ScrollSpec::default())
                .child(list),
        )
        .child(divider(t).key("wt-col-div-2"))
        .child(footer.key("wt-col-footer"))
}

fn mode_chip(t: &Theme, value: &'static str, label: &'static str, current: &str) -> El {
    let on = current == value;
    row()
        .key(format!("wt-col-mode-{value}"))
        .role("radio")
        .label(label)
        .checked(on)
        .focusable(true)
        .grow(1.0)
        .h(26.0)
        .center()
        .radius(7.0)
        .fill(if on { t.tint } else { t.field })
        .border(1.0, if on { t.accent.alpha(0.6) } else { t.border })
        .hover_fill(if on { t.tint } else { t.hover })
        .on_press(move |s: &mut AppState| {
            s.walkthrough_ui.snap_mode = value.to_string();
            if let Some(b) = s.backend.clone() {
                b.patch_walkthrough_core_settings(
                    s.walkthrough_ui.auto_mode,
                    s.walkthrough_ui.capture_delay_secs,
                    s.walkthrough_ui.snap_mode.clone(),
                    s.walkthrough_ui.minimize_to_tray,
                    s.walkthrough_ui.follow_notes,
                    s.walkthrough_ui.writer_agent.clone(),
                    s.walkthrough_ui.writeup_prompt.text.clone(),
                );
            }
        })
        .child(
            text(label)
                .font(font(11.0, if on { 620.0 } else { 480.0 }))
                .color(if on { t.accent_soft } else { t.muted }),
        )
}
