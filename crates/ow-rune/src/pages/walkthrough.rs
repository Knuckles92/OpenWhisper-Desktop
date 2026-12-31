//! Full-parity Walkthrough Capture, Storyboard Review (`Spoken` + `Write-up`), Searchable
//! Library Modal with Retention Policy, Write-up Prompt & Styles Editor, Send to Agent Popover
//! (with live T3 Code threads), Draft Recovery, and Full-Size Screenshot Zoom Viewer.

use crate::app_models::{InkSessionState, SnapDestination, SnapSessionState};
use crate::bridge_walkthrough::{
    AfterWalkthroughSave, active_version_patch, next_writeup_operation_id,
};
use crate::icons;
use crate::media::make_demo_screenshot;
use crate::state::{AppState, ToastTone};
use crate::state_walkthrough::{
    COPY_FORMAT_CHOICES, PendingLibraryAction, PromptModalMode, RETENTION_PRESETS, ReviewViewMode,
    WalkthroughDraftAction, WriteupDisplayMode, ZoomShotState, active_writeup_version,
    copy_confirmation_message, copy_format_label, detail_versions, format_bytes,
    markdown_preview_text, parse_copy_format, split_writeup_rows, style_for_instructions,
    version_markdown,
};
use crate::theme::{Theme, font, parse_hex_color};
use crate::widgets::{
    badge, card, danger_button, divider, empty_state, fmt_clock, heading, icon_button,
    markdown_view, modal_shell, panel, pill_button, ref_chip, search_field, section_label,
    short_timestamp, single_line_input, switch,
};
use ow_app::controller::UiAppSettingsPatch;
use ow_automation::actions::walkthrough::Destination as WalkthroughSendDestination;
use ow_core::{WalkthroughCopyFormat, WalkthroughSnapMode};
use ow_walkthrough::desktop::{
    LiveBoardEdit, UiWalkthroughDetail, UiWalkthroughSummary, WalkthroughDocumentAction,
};
use ow_walkthrough::library::PromptEdit;
use rune::{
    Color, DragItem, El, ScrollSpec, SurfaceFit, TextEdit, Tx, col, el, icon, row, text, text_input,
};

// ---------------------------------------------------------------------------
// Public Overlay Modals (wired into `shell.rs`)
// ---------------------------------------------------------------------------

#[must_use]
pub fn overlay_modal(s: &AppState, t: &Theme, size: [f32; 2]) -> Option<El> {
    if let Some(del_id) = &s.wt_deep.delete_confirm_id {
        return Some(delete_confirm_modal(s, t, del_id));
    }
    if let Some(pending) = &s.wt_deep.pending_library_action {
        return Some(library_confirm_modal(s, t, pending));
    }
    if let Some(zoom) = &s.wt_deep.zoom_shot {
        return Some(screenshot_zoom_modal(s, t, zoom, size));
    }
    if s.wt_deep.prompt_modal.is_some() {
        return Some(prompt_styles_modal(s, t, size));
    }
    if s.wt_deep.library_open {
        return Some(walkthrough_library_modal(s, t, size));
    }
    None
}

/// Dismiss the top-most Walkthrough overlay modal (returns `true` if one was closed).
pub fn dismiss_top_overlay(s: &mut AppState) -> bool {
    if s.wt_deep.delete_confirm_id.is_some() {
        s.wt_deep.delete_confirm_id = None;
        return true;
    }
    if s.wt_deep.pending_library_action.is_some() {
        s.wt_deep.pending_library_action = None;
        return true;
    }
    if s.wt_deep.zoom_shot.is_some() {
        s.wt_deep.zoom_shot = None;
        return true;
    }
    if s.wt_deep.prompt_modal.is_some() {
        s.wt_deep.prompt_modal = None;
        return true;
    }
    if s.wt_deep.library_open {
        s.wt_deep.library_open = false;
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// Main Walkthrough Page View
// ---------------------------------------------------------------------------

#[must_use]
pub fn view(s: &AppState, t: &Theme, wide: bool, content_w: f32) -> El {
    let board_width = content_w - if wide { 408.0 } else { 28.0 };
    let board = storyboard_pane(s, t, board_width);
    if wide {
        row()
            .key("walkthrough-wide")
            .w_full()
            .h_full()
            .px(22.0)
            .pt(16.0)
            .pb(18.0)
            .gap(16.0)
            .child(
                col()
                    .key("wt-left-scroll")
                    .w(348.0)
                    .h_full()
                    .scroll(ScrollSpec::default())
                    .child(left_column(s, t).w(348.0)),
            )
            .child(board.grow(1.0).min_w(0.0).h_full())
    } else {
        col()
            .key("wt-narrow-scroll")
            .w_full()
            .h_full()
            .scroll(ScrollSpec::default())
            .child(
                col()
                    .w_full()
                    .padding(14.0)
                    .pb(96.0)
                    .gap(14.0)
                    .child(controls_card(s, t))
                    .child(capture_settings_card(s, t))
                    .child(board.w_full().min_h(520.0))
                    .child(library_card(s, t)),
            )
    }
}

fn left_column(s: &AppState, t: &Theme) -> El {
    col()
        .gap(14.0)
        .pb(18.0)
        .child(controls_card(s, t))
        .child(capture_settings_card(s, t))
        .child(library_card(s, t))
}

fn parse_snap_mode(mode: &str) -> WalkthroughSnapMode {
    match mode {
        "window" => WalkthroughSnapMode::Window,
        "screen" | "full" => WalkthroughSnapMode::Screen,
        "delayed" => WalkthroughSnapMode::Delayed,
        _ => WalkthroughSnapMode::Region,
    }
}

fn agent_display_label(id: &str) -> String {
    match id {
        "t3" => "T3 Code".to_owned(),
        "claude_code" => "Claude Code".to_owned(),
        "codex" => "Codex".to_owned(),
        "opencode" | "opencode_cli" => "OpenCode".to_owned(),
        other => other.to_owned(),
    }
}

fn persist_walkthrough_prefs(s: &AppState) {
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
}

fn open_library(s: &mut AppState) {
    s.wt_deep.library_open = true;
    s.wt_deep.pending_library_action = None;
    if s.wt_deep.library_selected_id.is_none() {
        s.wt_deep.library_selected_id = s
            .selected_walkthrough
            .as_ref()
            .map(|d| d.id.clone())
            .or_else(|| s.walkthroughs.first().map(|w| w.id.clone()));
    }
    if let Some(b) = s.backend.clone() {
        b.refresh_walkthroughs();
        b.walkthrough_retention();
        b.walkthrough_styles();
        b.get_walkthrough_writing();
        if let Some(id) = s.wt_deep.library_selected_id.clone() {
            b.load_walkthrough_detail_full(id);
        }
    }
}

fn save_current_review(
    s: &mut AppState,
    tx: &mut Tx,
    toast_msg: Option<&'static str>,
    after: AfterWalkthroughSave,
) {
    let Some(detail) = s.selected_walkthrough.clone() else {
        return;
    };
    s.wt_deep.ensure_synced(&detail);
    let mode = s.wt_deep.effective_review_mode(&detail);
    let patch = match mode {
        ReviewViewMode::Spoken => s.wt_deep.build_spoken_patch(),
        ReviewViewMode::Writeup => match s.wt_deep.build_writeup_patch(&detail) {
            Some(p) => p,
            None => s.wt_deep.build_spoken_patch(),
        },
    };
    if let Some(b) = s.backend.clone() {
        s.wt_deep.saving = true;
        b.update_walkthrough(detail.id, patch, toast_msg, after);
    } else {
        // Offline/demo mode local save
        if let Some(sel) = &mut s.selected_walkthrough {
            match mode {
                ReviewViewMode::Spoken => {
                    sel.shots = s
                        .wt_deep
                        .draft_shots
                        .iter()
                        .map(|r| {
                            let mut sh = r.shot.clone();
                            sh.narration = r.narration.text.clone();
                            sh
                        })
                        .collect();
                    sel.shot_count = sel.shots.iter().filter(|sh| sh.included).count();
                    sel.trailing_narration = s.wt_deep.draft_tail.text.clone();
                }
                ReviewViewMode::Writeup => {
                    let md = s.wt_deep.current_writeup_markdown();
                    let ver = active_writeup_version(sel);
                    sel.writeup_markdown = md.clone();
                    if let Some(v) = sel.writeup_versions.iter_mut().find(|v| v.version == ver) {
                        v.markdown = md;
                    }
                }
            }
            let cloned = sel.clone();
            s.wt_deep.sync_from_detail(&cloned, false);
        }
        if let Some(msg) = toast_msg {
            s.toast(msg, ToastTone::Success, tx);
        }
    }
}

fn open_zoom_for_shot(
    s: &mut AppState,
    walkthrough_id: String,
    version: u32,
    shot_id: String,
    title: String,
) {
    let media_key = format!("full:{walkthrough_id}:{version}:{shot_id}");
    let cached = s.media.contains(&media_key);
    s.wt_deep.zoom_shot = Some(ZoomShotState {
        walkthrough_id: walkthrough_id.clone(),
        version,
        shot_id: shot_id.clone(),
        title,
        media_key: media_key.clone(),
        loading: !cached && s.backend.is_some(),
        error: None,
    });
    if !cached && let Some(b) = s.backend.clone() {
        b.get_walkthrough_screenshot(walkthrough_id, version, shot_id, media_key);
    }
}

// ---------------------------------------------------------------------------
// Left Column Cards
// ---------------------------------------------------------------------------

fn controls_card(s: &AppState, t: &Theme) -> El {
    let live = s.walkthrough_recording;
    let paused = s.walkthrough_paused;
    let active_id = s
        .active_walkthrough
        .as_ref()
        .map(|w| w.id.clone())
        .unwrap_or_default();
    let active_notes_enabled = s
        .active_walkthrough
        .as_ref()
        .is_some_and(|w| w.notes_enabled)
        || s.backend.is_none();
    let shot_count = s.active_walkthrough.as_ref().map_or(0, |w| w.shots.len());
    let countdown = s.wt_deep.snap_countdown_secs;

    let mut c = card(t).gap(12.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(text("Walkthrough").font(font(16.5, 650.0)).color(t.text))
            .child(if live {
                badge(
                    if paused { "Paused" } else { "Capturing" },
                    if paused { t.amber_text } else { t.green_text },
                    if paused { t.amber_wash } else { t.green_wash },
                )
            } else {
                badge(
                    if s.walkthrough_ui.auto_mode {
                        "Auto Mode"
                    } else {
                        "Narrated Steps"
                    },
                    t.accent_soft,
                    t.tint,
                )
            }),
    );

    if !live {
        c = c
            .child(single_line_input(
                t,
                "wt-title-input",
                "Walkthrough title…",
                &s.walkthrough_title_input,
                |s| &mut s.walkthrough_title_input,
            ))
            .child(
                row()
                    .key("wt-start-btn")
                    .role("button")
                    .label("Start Walkthrough")
                    .focusable(true)
                    .w_full()
                    .h(48.0)
                    .gap(9.0)
                    .center()
                    .radius(12.0)
                    .continuous_corners()
                    .fill(t.accent)
                    .hover_brightness(1.08)
                    .press_scale(0.98)
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        if s.wt_deep.finishing || s.walkthrough_writing {
                            return;
                        }
                        let title = s.walkthrough_title_input.text.trim().to_string();
                        let auto = s.walkthrough_ui.auto_mode;
                        let style_opt = if s.settings.walkthrough_ai_writeup {
                            let styles = s.wt_deep.effective_styles();
                            let style_name = style_for_instructions(
                                &s.walkthrough_ui.writeup_prompt.text,
                                styles,
                            )
                            .map(|st| st.name.clone())
                            .unwrap_or_else(|| {
                                if s.walkthrough_ui.writeup_prompt.text.trim().is_empty() {
                                    "Walkthrough".to_owned()
                                } else {
                                    "Your own".to_owned()
                                }
                            });
                            Some(style_name)
                        } else {
                            None
                        };
                        if let Some(b) = s.backend.clone() {
                            b.start_walkthrough_with_style(title, auto, style_opt);
                        } else {
                            s.walkthrough_recording = true;
                            s.walkthrough_paused = false;
                            s.walkthrough_ui.elapsed_secs = 18.0;
                            crate::windows::walkthrough_column::open(s, tx);
                            s.toast("Started walkthrough capture", ToastTone::Success, tx);
                        }
                    })
                    .child(icon(&icons::CAMERA, 18.0).color(Color::WHITE))
                    .child(
                        text("Start Walkthrough")
                            .font(font(14.5, 650.0))
                            .color(Color::WHITE),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        pill_button(t, "wt-quick-snap", "Quick Snap", Some(&icons::CROP), false)
                            .grow(1.0)
                            .on_press(|s: &mut AppState, tx: &mut Tx| {
                                if let Some(b) = s.backend.clone() {
                                    b.handle_snap_request(
                                        ow_walkthrough::snap_session::Request::new(
                                            None,
                                            ow_walkthrough::snap_session::Source::Panel,
                                            WalkthroughSnapMode::Region,
                                            None,
                                        ),
                                    );
                                } else {
                                    s.snap_session = Some(SnapSessionState::new(
                                        SnapDestination::Standalone,
                                        make_demo_screenshot(0, 1280, 800),
                                        false,
                                    ));
                                    crate::windows::snap::open(s, tx);
                                }
                            }),
                    )
                    .child(
                        pill_button(
                            t,
                            "wt-open-ink",
                            "Live Ink",
                            Some(&icons::EDIT),
                            s.ink_session.is_some(),
                        )
                        .grow(1.0)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            if s.ink_session.is_some() {
                                s.ink_session = None;
                                crate::windows::ink::close(s);
                            } else {
                                let wid = s
                                    .selected_walkthrough
                                    .as_ref()
                                    .map(|w| w.id.clone())
                                    .unwrap_or_else(|| "standalone".into());
                                if let Some(b) = s.backend.clone() {
                                    b.open_live_ink_session(
                                        wid,
                                        s.walkthrough_ui.auto_mode,
                                        s.walkthrough_ui.capture_delay_secs,
                                    );
                                } else {
                                    s.ink_session = Some(InkSessionState::new(
                                        wid,
                                        s.walkthrough_ui.auto_mode,
                                        s.walkthrough_ui.capture_delay_secs,
                                    ));
                                    crate::windows::ink::open(s, tx);
                                }
                            }
                        }),
                    ),
            )
            .child(
                pill_button(
                    t,
                    "wt-open-library-top",
                    format!("Walkthrough Library ({})", s.walkthroughs.len()),
                    Some(&icons::FOLDER),
                    false,
                )
                .w_full()
                .on_press(|s: &mut AppState| open_library(s)),
            );
    } else {
        let snap_id = active_id.clone();
        let undo_id = active_id.clone();
        let note_id = active_id.clone();
        let ink_id = active_id.clone();
        let pause_id = active_id.clone();
        let cancel_id = active_id.clone();
        let finish_id = active_id;

        c = c
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .child(
                        pill_button(
                            t,
                            "wt-snap-btn",
                            if countdown > 0 {
                                format!("Cancel · {countdown}s")
                            } else {
                                "Snap Screenshot Step".to_owned()
                            },
                            Some(if countdown > 0 {
                                &icons::CLOCK
                            } else {
                                &icons::CAMERA
                            }),
                            true,
                        )
                        .grow(1.0)
                        .h(42.0)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if paused || s.wt_deep.finishing {
                                return;
                            }
                            if s.wt_deep.snap_countdown_secs > 0 {
                                if let Some(b) = s.backend.clone() {
                                    b.cancel_snap_countdown(snap_id.clone());
                                } else {
                                    s.wt_deep.snap_countdown_secs = 0;
                                }
                                return;
                            }
                            if let Some(b) = s.backend.clone() {
                                let mode = parse_snap_mode(&s.walkthrough_ui.snap_mode);
                                b.request_walkthrough_snap(snap_id.clone(), Some(mode));
                            } else {
                                s.snap_session = Some(SnapSessionState::new(
                                    SnapDestination::WalkthroughShot {
                                        walkthrough_id: snap_id.clone(),
                                        shot_id: None,
                                    },
                                    make_demo_screenshot(1, 1280, 800),
                                    false,
                                ));
                                crate::windows::snap::open(s, tx);
                            }
                        }),
                    )
                    .child(
                        icon_button(
                            t,
                            "wt-undo-live",
                            "Undo last capture",
                            &icons::UNDO,
                            if shot_count == 0 { t.faint } else { t.text },
                            42.0,
                        )
                        .fill(t.field)
                        .border(1.0, t.border)
                        .on_press(move |s: &mut AppState| {
                            if shot_count > 0
                                && !s.wt_deep.finishing
                                && let Some(b) = s.backend.clone()
                            {
                                b.edit_walkthrough_board(undo_id.clone(), LiveBoardEdit::Undo);
                            }
                        }),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        pill_button(
                            t,
                            "wt-pop-column",
                            "Floating Column",
                            Some(&icons::EXTERNAL_LINK),
                            s.walkthrough_column_window.is_some(),
                        )
                        .grow(1.0)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            if s.walkthrough_column_window.is_some() {
                                crate::windows::walkthrough_column::close(s);
                            } else {
                                crate::windows::walkthrough_column::open(s, tx);
                            }
                        }),
                    )
                    .child(
                        pill_button(
                            t,
                            "wt-live-ink",
                            "Live Ink",
                            Some(&icons::EDIT),
                            s.ink_session.is_some(),
                        )
                        .grow(1.0)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if s.ink_session.is_some() {
                                s.ink_session = None;
                                crate::windows::ink::close(s);
                            } else if let Some(b) = s.backend.clone() {
                                b.open_live_ink_session(
                                    ink_id.clone(),
                                    s.walkthrough_ui.auto_mode,
                                    s.walkthrough_ui.capture_delay_secs,
                                );
                            } else {
                                s.ink_session = Some(InkSessionState::new(
                                    ink_id.clone(),
                                    s.walkthrough_ui.auto_mode,
                                    s.walkthrough_ui.capture_delay_secs,
                                ));
                                crate::windows::ink::open(s, tx);
                            }
                        }),
                    ),
            );

        if active_notes_enabled {
            let note_on = s.walkthrough_ui.note_held;
            c = c.child(
                pill_button(
                    t,
                    "wt-hold-note",
                    if note_on {
                        "Recording Agent Note… (Release)"
                    } else {
                        "Record Agent Note (Excluded from Doc)"
                    },
                    Some(&icons::STICKY_NOTE),
                    note_on,
                )
                .w_full()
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

        if s.walkthrough_ui.cancel_confirming {
            c = c.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        pill_button(t, "wt-cancel-keep", "Keep", None, false)
                            .grow(1.0)
                            .on_press(|s: &mut AppState| {
                                s.walkthrough_ui.cancel_confirming = false;
                            }),
                    )
                    .child(
                        danger_button(t, "wt-cancel-discard", "Discard", Some(&icons::TRASH))
                            .grow(1.0)
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                if let Some(b) = s.backend.clone() {
                                    b.cancel_walkthrough(cancel_id.clone());
                                } else {
                                    s.walkthrough_recording = false;
                                    s.walkthrough_ui.cancel_confirming = false;
                                    crate::windows::walkthrough_column::close(s);
                                    crate::windows::ink::close(s);
                                    s.toast("Walkthrough discarded", ToastTone::Info, tx);
                                }
                            }),
                    ),
            );
        } else {
            c = c.child(
                row()
                    .w_full()
                    .gap(6.0)
                    .child(
                        pill_button(
                            t,
                            "wt-pause-btn",
                            if paused { "Resume" } else { "Pause" },
                            Some(if paused { &icons::PLAY } else { &icons::PAUSE }),
                            false,
                        )
                        .grow(1.0)
                        .on_press(move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.pause_walkthrough(pause_id.clone(), !paused);
                            } else {
                                s.walkthrough_paused = !paused;
                            }
                        }),
                    )
                    .child(danger_button(t, "wt-cancel-btn", "Cancel", None).on_press(
                        |s: &mut AppState| {
                            s.walkthrough_ui.cancel_confirming = true;
                        },
                    ))
                    .child(
                        pill_button(
                            t,
                            "wt-finish-btn",
                            if s.wt_deep.finishing {
                                "Finishing…"
                            } else {
                                "Finish"
                            },
                            Some(&icons::CHECK),
                            true,
                        )
                        .grow(1.0)
                        .on_press(move |s: &mut AppState| {
                            if s.wt_deep.finishing {
                                return;
                            }
                            if let Some(b) = s.backend.clone() {
                                s.wt_deep.finishing = true;
                                b.finish_walkthrough(finish_id.clone());
                            } else {
                                s.walkthrough_recording = false;
                                crate::windows::walkthrough_column::close(s);
                                crate::windows::ink::close(s);
                            }
                        }),
                    ),
            );
        }
    }
    c
}

fn capture_settings_card(s: &AppState, t: &Theme) -> El {
    let ui = &s.walkthrough_ui;
    let locked = s.walkthrough_recording;
    let styles = s.wt_deep.effective_styles();
    let matched_style = style_for_instructions(&ui.writeup_prompt.text, styles);

    let mut delay_row = row().w_full().gap(4.0);
    for (sec, lbl) in [
        (0u8, "0s"),
        (1, "1s"),
        (2, "2s"),
        (3, "3s"),
        (5, "5s"),
        (10, "10s"),
    ] {
        let on = ui.capture_delay_secs == sec;
        delay_row = delay_row.child(
            row()
                .key(format!("wt-delay-{sec}"))
                .role("radio")
                .label(format!("Capture delay {lbl}"))
                .checked(on)
                .focusable(!locked)
                .grow(1.0)
                .h(26.0)
                .center()
                .radius(7.0)
                .fill(if on { t.tint } else { t.field })
                .border(1.0, if on { t.accent.alpha(0.6) } else { t.border })
                .on_press(move |s: &mut AppState| {
                    if s.walkthrough_recording {
                        return;
                    }
                    s.walkthrough_ui.capture_delay_secs = sec;
                    persist_walkthrough_prefs(s);
                })
                .child(
                    text(lbl)
                        .font(font(11.0, if on { 650.0 } else { 460.0 }))
                        .color(if on { t.accent_soft } else { t.muted }),
                ),
        );
    }

    let mut snap_row = row().w_full().gap(5.0);
    for (val, lbl) in [
        ("region", "Region"),
        ("window", "Window"),
        ("screen", "Screen"),
        ("delayed", "3s Delay"),
    ] {
        let on = ui.snap_mode == val;
        snap_row = snap_row.child(
            row()
                .key(format!("wt-snapmode-{val}"))
                .role("radio")
                .label(lbl)
                .checked(on)
                .focusable(true)
                .grow(1.0)
                .h(28.0)
                .center()
                .radius(8.0)
                .fill(if on { t.tint } else { t.field })
                .border(1.0, if on { t.accent.alpha(0.6) } else { t.border })
                .on_press(move |s: &mut AppState| {
                    s.walkthrough_ui.snap_mode = val.to_string();
                    persist_walkthrough_prefs(s);
                })
                .child(
                    text(lbl)
                        .font(font(11.0, if on { 620.0 } else { 480.0 }))
                        .color(if on { t.accent_soft } else { t.muted }),
                ),
        );
    }

    let is_agent_installed = |id: &str| -> bool {
        if s.backend.is_none() || s.installed_agents.is_empty() {
            return true;
        }
        s.installed_agents.iter().any(|a| {
            a.available
                && (a.id == id
                    || (id == "opencode_cli" && a.id == "opencode")
                    || (id == "claude_code" && a.id == "claude"))
        })
    };
    let mut writer_choices: Vec<(&'static str, &'static str, bool)> = vec![
        ("claude_code", "Claude", is_agent_installed("claude_code")),
        ("codex", "Codex", is_agent_installed("codex")),
        (
            "opencode_cli",
            "OpenCode",
            is_agent_installed("opencode_cli"),
        ),
    ];
    if s.settings.remote_paired_host.is_some() {
        writer_choices.push(("remote_host", "Paired Host", true));
    }

    let mut writer_row = row().w_full().gap(5.0).flex_wrap();
    for (val, lbl, installed) in writer_choices {
        let on = ui.writer_agent == val;
        writer_row = writer_row.child(
            row()
                .key(format!("wt-writer-{val}"))
                .role("radio")
                .label(if installed {
                    lbl.to_string()
                } else {
                    format!("{lbl} (Not installed)")
                })
                .help(if installed {
                    format!("Use {lbl} for AI write-ups")
                } else {
                    format!("{lbl} CLI was not detected on PATH")
                })
                .checked(on)
                .focusable(!locked)
                .grow(1.0)
                .h(28.0)
                .px(6.0)
                .gap(4.0)
                .center()
                .radius(7.0)
                .opacity(if installed { 1.0 } else { 0.65 })
                .fill(if on { t.purple_wash } else { t.field })
                .border(1.0, if on { t.purple.alpha(0.6) } else { t.border })
                .on_press(move |s: &mut AppState| {
                    if s.walkthrough_recording {
                        return;
                    }
                    s.walkthrough_ui.writer_agent = val.to_string();
                    persist_walkthrough_prefs(s);
                })
                .child(
                    text(if installed {
                        lbl.to_string()
                    } else {
                        format!("{lbl} (CLI?)")
                    })
                    .font(font(10.8, if on { 620.0 } else { 480.0 }))
                    .color(if on { t.purple_text } else { t.muted })
                    .truncate(),
                ),
        );
    }

    // Write-up style preset selector
    let mut style_list = col().w_full().gap(4.0);
    for st in styles.iter().take(6) {
        let sid = st.id.clone();
        let instr = st.instructions.clone();
        let is_default = styles.first().is_some_and(|first| first.id == st.id);
        let on = matched_style.is_some_and(|m| m.id == st.id);
        style_list = style_list.child(
            row()
                .key(format!("wt-style-chip-{sid}"))
                .role("radio")
                .label(format!("Write-up style {}", st.name))
                .checked(on)
                .focusable(true)
                .w_full()
                .h(28.0)
                .px(9.0)
                .center_y()
                .justify_between()
                .radius(7.0)
                .fill(if on { t.purple_wash } else { t.field })
                .border(1.0, if on { t.purple.alpha(0.6) } else { t.border })
                .hover_fill(if on { t.purple_wash } else { t.hover })
                .on_press(move |s: &mut AppState| {
                    let words = if is_default {
                        String::new()
                    } else {
                        instr.clone()
                    };
                    s.walkthrough_ui.writeup_prompt = TextEdit::new(&words);
                    if let Some(b) = s.backend.clone() {
                        b.edit_walkthrough_prompt(
                            PromptEdit::Use {
                                instructions: words,
                            },
                            false,
                            None,
                        );
                    }
                })
                .child(
                    text(st.name.clone())
                        .font(font(11.5, if on { 620.0 } else { 460.0 }))
                        .color(if on { t.purple_text } else { t.text })
                        .truncate(),
                )
                .child(if on {
                    icon(&icons::CHECK, 12.0).color(t.purple_text)
                } else {
                    el()
                }),
        );
    }

    // On-finish clipboard format picker
    let cur_copy = parse_copy_format(&s.settings.walkthrough_default_export);
    let mut copy_fmt_row = row().w_full().gap(4.0);
    for &(fmt, key_str, short_lbl) in &[
        (WalkthroughCopyFormat::Pdf, "pdf", "PDF"),
        (WalkthroughCopyFormat::AgentTask, "agent_task", "Agent"),
        (WalkthroughCopyFormat::Both, "both", "Both"),
        (WalkthroughCopyFormat::Agent, "markdown", "MD"),
        (WalkthroughCopyFormat::Word, "docx", "Word"),
    ] {
        let on = cur_copy == fmt;
        copy_fmt_row = copy_fmt_row.child(
            row()
                .key(format!("wt-def-copy-{key_str}"))
                .role("radio")
                .label(format!("Copy on finish: {short_lbl}"))
                .checked(on)
                .focusable(true)
                .grow(1.0)
                .h(26.0)
                .center()
                .radius(7.0)
                .fill(if on { t.tint } else { t.field })
                .border(1.0, if on { t.accent.alpha(0.6) } else { t.border })
                .on_press(move |s: &mut AppState| {
                    s.settings.walkthrough_default_export = key_str.to_owned();
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        walkthrough_default_export: Some(key_str.to_owned()),
                        ..Default::default()
                    });
                })
                .child(
                    text(short_lbl)
                        .font(font(10.5, if on { 650.0 } else { 460.0 }))
                        .color(if on { t.accent_soft } else { t.muted }),
                ),
        );
    }

    card(t)
        .gap(10.0)
        .opacity(if locked { 0.65 } else { 1.0 })
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(section_label(t, "CAPTURE & WRITE-UP"))
                .child(if locked {
                    badge("Locked while recording", t.amber_text, t.amber_wash)
                } else {
                    el()
                }),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    col()
                        .gap(1.0)
                        .child(text("Auto Mode").font(font(12.5, 560.0)).color(t.text))
                        .child(
                            text("Snap clicks & live drawings automatically")
                                .font(font(11.0, 400.0))
                                .color(t.faint),
                        ),
                )
                .child(switch(
                    t,
                    "wt-auto-mode",
                    "Auto Mode",
                    ui.auto_mode,
                    |s, _| {
                        if s.walkthrough_recording {
                            return;
                        }
                        s.walkthrough_ui.auto_mode = !s.walkthrough_ui.auto_mode;
                        persist_walkthrough_prefs(s);
                    },
                )),
        )
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(text("Snap Mode").font(font(11.5, 550.0)).color(t.muted))
                .child(snap_row),
        )
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(text("Capture Delay").font(font(11.5, 550.0)).color(t.muted))
                .child(delay_row),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("Minimize to tray")
                        .font(font(12.0, 520.0))
                        .color(t.text),
                )
                .child(switch(
                    t,
                    "wt-min-tray",
                    "Minimize to tray",
                    ui.minimize_to_tray,
                    |s, _| {
                        s.walkthrough_ui.minimize_to_tray = !s.walkthrough_ui.minimize_to_tray;
                        persist_walkthrough_prefs(s);
                    },
                )),
        )
        .child(divider(t))
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    col()
                        .gap(1.0)
                        .child(text("AI Write-up").font(font(12.5, 560.0)).color(t.text))
                        .child(
                            text("Turn narration + steps into a clean guide")
                                .font(font(11.0, 400.0))
                                .color(t.faint),
                        ),
                )
                .child(switch(
                    t,
                    "wt-ai-writeup",
                    "AI Write-up",
                    s.settings.walkthrough_ai_writeup,
                    |s, _| {
                        let next = !s.settings.walkthrough_ai_writeup;
                        s.dispatch_patch_settings(UiAppSettingsPatch {
                            walkthrough_ai_writeup: Some(next),
                            ..Default::default()
                        });
                    },
                )),
        )
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(text("Writer Agent").font(font(11.5, 550.0)).color(t.muted))
                .child(writer_row),
        )
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(
                            text("Write-up Style")
                                .font(font(11.5, 550.0))
                                .color(t.muted),
                        )
                        .child(badge(
                            matched_style
                                .map(|st| st.name.clone())
                                .unwrap_or_else(|| "Custom".to_owned()),
                            t.purple_text,
                            t.purple_wash,
                        )),
                )
                .child(style_list),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .child(
                    pill_button(
                        t,
                        "wt-open-prompt-modal",
                        "Edit Prompt…",
                        Some(&icons::EDIT),
                        false,
                    )
                    .grow(1.0)
                    .on_press(|s: &mut AppState| {
                        let cur = s.walkthrough_ui.writeup_prompt.text.clone();
                        if let Some(b) = s.backend.clone()
                            && !s.wt_deep.styles_loaded
                        {
                            b.walkthrough_styles();
                        }
                        s.wt_deep
                            .open_prompt_modal(PromptModalMode::Edit, &cur, None);
                    }),
                )
                .child(
                    pill_button(
                        t,
                        "wt-new-style-modal",
                        "New Style",
                        Some(&icons::PLUS),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        if let Some(b) = s.backend.clone()
                            && !s.wt_deep.styles_loaded
                        {
                            b.walkthrough_styles();
                        }
                        s.wt_deep.open_prompt_modal(PromptModalMode::New, "", None);
                    }),
                ),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("Follow agent notes")
                        .font(font(12.0, 520.0))
                        .color(t.text),
                )
                .child(switch(
                    t,
                    "wt-follow-notes",
                    "Follow agent notes",
                    ui.follow_notes,
                    |s, _| {
                        s.walkthrough_ui.follow_notes = !s.walkthrough_ui.follow_notes;
                        persist_walkthrough_prefs(s);
                    },
                )),
        )
        .child(divider(t))
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(
                    text("Copy On Finish")
                        .font(font(11.5, 550.0))
                        .color(t.muted),
                )
                .child(copy_fmt_row),
        )
}

fn library_card(s: &AppState, t: &Theme) -> El {
    let mut c = card(t).gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "SAVED WALKTHROUGHS"))
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(badge(format!("{}", s.walkthroughs.len()), t.muted, t.field))
                    .child(
                        icon_button(
                            t,
                            "wt-lib-popout",
                            "Open Walkthrough Library",
                            &icons::FOLDER,
                            t.accent_soft,
                            26.0,
                        )
                        .on_press(|s: &mut AppState| open_library(s)),
                    ),
            ),
    );

    if s.walkthroughs.is_empty() {
        c = c.child(
            text("Capture narrated visual guides and export them to Markdown, Word, or PDF.")
                .font(font(12.0, 400.0).lh(17.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        );
    } else {
        for item in s.walkthroughs.iter().take(6) {
            c = c.child(library_row(s, t, item));
        }
        if s.walkthroughs.len() > 6 {
            c = c.child(
                pill_button(
                    t,
                    "wt-lib-see-all",
                    format!("Search all {} walkthroughs…", s.walkthroughs.len()),
                    Some(&icons::SEARCH),
                    false,
                )
                .w_full()
                .on_press(|s: &mut AppState| open_library(s)),
            );
        }
    }
    c
}

fn library_row(s: &AppState, t: &Theme, item: &UiWalkthroughSummary) -> El {
    let id = item.id.clone();
    let selected = s
        .selected_walkthrough
        .as_ref()
        .is_some_and(|w| w.id == item.id);

    let thumb = if let Some(px) = s
        .media
        .pixels("shot-1")
        .or_else(|| s.media.pixels("wt-ready-thumb"))
    {
        el().size(52.0, 36.0)
            .radius(6.0)
            .pixels_fit(px, SurfaceFit::Fit)
            .border(1.0, t.border)
    } else {
        el().size(52.0, 36.0)
            .radius(6.0)
            .center()
            .fill(t.surface)
            .border(1.0, t.border)
            .child(icon(&icons::CAMERA, 14.0).color(t.faint))
    };

    let mut meta_row = row().w_full().gap(5.0).center_y();
    if item.status == "interrupted" {
        meta_row = meta_row.child(badge("Draft", t.amber_text, t.amber_wash));
    } else if item.written_up {
        meta_row = meta_row.child(badge("AI", t.purple_text, t.purple_wash));
    }
    if let Some(ref_code) = &item.reference {
        meta_row = meta_row.child(ref_chip(s, t, "wt-list", ref_code));
    }
    meta_row = meta_row.child(
        text(format!(
            "{} · {}",
            short_timestamp(&item.created_at),
            fmt_clock(item.duration_sec)
        ))
        .font(font(10.5, 420.0))
        .color(t.faint)
        .truncate(),
    );

    row()
        .key(format!("wt-lib-{id}"))
        .role("button")
        .label(format!("Open walkthrough {}", item.title))
        .focusable(true)
        .w_full()
        .padding(9.0)
        .gap(9.0)
        .center_y()
        .radius(10.0)
        .fill(if selected { t.tint } else { t.field })
        .border(
            1.0,
            if selected {
                t.accent.alpha(0.6)
            } else {
                t.border
            },
        )
        .hover_fill(if selected { t.tint } else { t.hover })
        .on_press(move |s: &mut AppState| {
            if let Some(b) = s.backend.clone() {
                b.load_walkthrough_detail_full(id.clone());
            }
        })
        .child(thumb)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .gap(6.0)
                        .child(
                            text(if item.title.trim().is_empty() {
                                "Untitled Walkthrough".to_string()
                            } else {
                                item.title.clone()
                            })
                            .font(font(12.5, 600.0))
                            .color(t.text)
                            .truncate()
                            .grow(1.0),
                        )
                        .child(badge(
                            format!("{} steps", item.shot_count),
                            t.muted,
                            t.surface,
                        )),
                )
                .child(meta_row),
        )
}

// ---------------------------------------------------------------------------
// Right Stage: Automatic Writing / Live Capture / Draft Recovery / Full Review
// ---------------------------------------------------------------------------

fn storyboard_pane(s: &AppState, t: &Theme, width: f32) -> El {
    // 1. Automatic post-finish AI write-up progress stage
    if let Some(job) = &s.wt_deep.writing_job
        && job.automatic
    {
        return panel(t)
            .key("wt-auto-writing-panel")
            .center()
            .padding(28.0)
            .child(writing_status_banner(s, t, job).w(460.0));
    }

    // 2. Active live recording stage
    if s.walkthrough_recording
        && let Some(active) = &s.active_walkthrough
    {
        return live_capture_pane(s, t, active);
    }

    // 3. Selected walkthrough (Interrupted Draft OR Completed Review)
    let Some(detail) = s.selected_walkthrough.as_ref() else {
        return panel(t).center().child(empty_state(
            t,
            &icons::CAMERA,
            "No walkthrough selected",
            "Start a Walkthrough to narrate steps while snapping annotated screenshots, then publish clean docs.",
        ));
    };

    if detail.status == "interrupted" {
        return panel(t)
            .key("wt-draft-panel")
            .child(draft_recovery_view(s, t, detail, false));
    }

    review_view(s, t, detail, false, width)
}

fn writing_status_banner(
    _s: &AppState,
    t: &Theme,
    job: &ow_walkthrough::write_up::WalkthroughWriting,
) -> El {
    let cancel_id = job.id.clone();
    let cancel_op = job.operation.clone();
    let stopping = job.stopping;
    row()
        .key(format!("wt-writing-status-{}", job.operation))
        .w_full()
        .px(14.0)
        .py(11.0)
        .gap(12.0)
        .center_y()
        .justify_between()
        .radius(12.0)
        .fill(t.purple_wash)
        .border(1.0, t.purple.alpha(0.5))
        .child(
            row()
                .gap(10.0)
                .center_y()
                .grow(1.0)
                .min_w(0.0)
                .child(icon(&icons::WAND_SPARKLES, 18.0).color(t.purple))
                .child(
                    col()
                        .gap(2.0)
                        .child(
                            text(if stopping {
                                "Stopping the write-up…"
                            } else {
                                "Writing your walkthrough…"
                            })
                            .font(font(13.5, 650.0))
                            .color(t.text),
                        )
                        .child(
                            text(if job.automatic {
                                "Your as-spoken walkthrough is already saved."
                            } else {
                                "Your saved versions are safe while the new write-up runs."
                            })
                            .font(font(11.5, 420.0))
                            .color(t.muted),
                        ),
                ),
        )
        .child(
            pill_button(
                t,
                "wt-cancel-writeup-btn",
                if stopping {
                    "Stopping…"
                } else {
                    "Cancel write-up"
                },
                Some(&icons::X),
                false,
            )
            .on_press(move |s: &mut AppState| {
                if !stopping && let Some(b) = s.backend.clone() {
                    b.cancel_walkthrough_writeup(cancel_id.clone(), cancel_op.clone());
                }
            }),
        )
}

fn live_capture_pane(s: &AppState, t: &Theme, detail: &UiWalkthroughDetail) -> El {
    let paused = s.walkthrough_paused;
    let wid = detail.id.clone();
    let header = row()
        .w_full()
        .px(20.0)
        .py(16.0)
        .center_y()
        .justify_between()
        .child(
            col()
                .gap(4.0)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(el().size(10.0, 10.0).radius(5.0).fill(if paused {
                            t.amber
                        } else {
                            t.red
                        }))
                        .child(heading(
                            t,
                            if paused {
                                "Walkthrough paused"
                            } else {
                                "Recording your walkthrough"
                            },
                        )),
                )
                .child(
                    text(format!(
                        "{} · {} screenshot{} · It opens here as a storyboard when you finish.",
                        fmt_clock(s.walkthrough_ui.elapsed_secs as u64),
                        detail.shots.len(),
                        if detail.shots.len() == 1 { "" } else { "s" }
                    ))
                    .font(font(12.0, 440.0))
                    .color(t.muted),
                ),
        )
        .child(
            pill_button(
                t,
                "wt-live-popout",
                "Pop out column",
                Some(&icons::EXTERNAL_LINK),
                false,
            )
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                crate::windows::walkthrough_column::open(s, tx);
            }),
        );

    let mut body = col().w_full().padding(20.0).gap(12.0);
    if detail.shots.is_empty() {
        body = body.child(empty_state(
            t,
            &icons::CAMERA,
            "Listening for narration…",
            "Take screenshots as you speak. Each shot closes the current step and attaches your words.",
        ));
    } else {
        for (idx, shot) in detail.shots.iter().enumerate() {
            let sid = shot.id.clone();
            let sid_edit = sid.clone();
            let sid_up = sid.clone();
            let sid_dn = sid.clone();
            let sid_rm = sid.clone();
            let wid_edit = wid.clone();
            let wid_up = wid.clone();
            let wid_dn = wid.clone();
            let wid_rm = wid.clone();
            let thumb = if let Some(px) = s.media.pixels(&shot.id) {
                el().w(180.0)
                    .h(108.0)
                    .radius(8.0)
                    .pixels_fit(px, SurfaceFit::Fit)
                    .border(1.0, t.border)
            } else {
                el().w(180.0)
                    .h(108.0)
                    .radius(8.0)
                    .center()
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(icon(&icons::CAMERA, 18.0).color(t.faint))
            };
            body = body.child(
                card(t).key(format!("wt-live-shot-{}", shot.id)).child(
                    row().w_full().gap(12.0).center_y().child(thumb).child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(6.0)
                            .child(
                                row()
                                    .w_full()
                                    .justify_between()
                                    .center_y()
                                    .child(
                                        row()
                                            .gap(8.0)
                                            .center_y()
                                            .child(badge(
                                                format!("Step {}", shot.step_number),
                                                Color::WHITE,
                                                t.accent,
                                            ))
                                            .child(
                                                text(format!(
                                                    "Captured at {}",
                                                    fmt_clock(shot.timestamp_sec as u64)
                                                ))
                                                .font(font(12.0, 500.0))
                                                .color(t.muted),
                                            ),
                                    )
                                    .child(
                                        row()
                                            .gap(4.0)
                                            .child(
                                                icon_button(
                                                    t,
                                                    format!("live-ed-{sid}"),
                                                    "Annotate",
                                                    &icons::EDIT,
                                                    t.accent_soft,
                                                    26.0,
                                                )
                                                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                                    let frame = s
                                                        .media
                                                        .get(&sid_edit)
                                                        .cloned()
                                                        .unwrap_or_else(|| {
                                                            make_demo_screenshot(
                                                                idx as u8, 960, 600,
                                                            )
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
                                                }),
                                            )
                                            .child(
                                                icon_button(
                                                    t,
                                                    format!("live-up-{sid}"),
                                                    "Move up",
                                                    &icons::ARROW_UP,
                                                    t.muted,
                                                    26.0,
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
                                                    format!("live-dn-{sid}"),
                                                    "Move down",
                                                    &icons::ARROW_DOWN,
                                                    t.muted,
                                                    26.0,
                                                )
                                                .on_press(move |s: &mut AppState| {
                                                    if let Some(b) = s.backend.clone() {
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
                                                    format!("live-rm-{sid}"),
                                                    "Remove",
                                                    &icons::TRASH,
                                                    t.red_text,
                                                    26.0,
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
                                    ),
                            )
                            .child(
                                text(if shot.window_title.is_empty() {
                                    "Desktop capture".to_owned()
                                } else {
                                    shot.window_title.clone()
                                })
                                .font(font(12.0, 440.0))
                                .color(t.faint),
                            ),
                    ),
                ),
            );
        }
    }

    panel(t)
        .key("wt-live-panel")
        .child(header)
        .child(divider(t))
        .child(
            col()
                .key("wt-live-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(body),
        )
}

// ---------------------------------------------------------------------------
// Interrupted Draft Recovery View (`WalkthroughDraft.tsx` parity)
// ---------------------------------------------------------------------------

fn draft_recovery_view(
    s: &AppState,
    t: &Theme,
    detail: &UiWalkthroughDetail,
    in_library: bool,
) -> El {
    let id = detail.id.clone();
    let audio_ready = detail.draft_audio_ready == Some(true);
    let busy = s.wt_deep.draft_busy;
    let resume_id = id.clone();
    let attach_id = id.clone();
    let recover_id = id.clone();
    let delete_id = id;

    let mut actions = row().w_full().gap(8.0).center_y().child(
        pill_button(
            t,
            "wt-draft-resume",
            if busy == Some(WalkthroughDraftAction::Resume) {
                "Resuming…"
            } else {
                "Resume recording"
            },
            Some(&icons::MIC),
            true,
        )
        .on_press(move |s: &mut AppState| {
            if s.wt_deep.draft_busy.is_some() {
                return;
            }
            if let Some(b) = s.backend.clone() {
                s.wt_deep.draft_busy = Some(WalkthroughDraftAction::Resume);
                let style = s
                    .settings
                    .walkthrough_ai_writeup
                    .then(|| "Walkthrough".to_owned());
                b.walkthrough_draft(
                    resume_id.clone(),
                    WalkthroughDraftAction::Resume,
                    s.walkthrough_ui.auto_mode,
                    style,
                );
            }
        }),
    );

    if !audio_ready {
        actions = actions.child(
            pill_button(
                t,
                "wt-draft-attach",
                if busy == Some(WalkthroughDraftAction::Attach) {
                    "Attaching…"
                } else {
                    "Choose WAV…"
                },
                Some(&icons::UPLOAD),
                false,
            )
            .on_press(move |s: &mut AppState| {
                if s.wt_deep.draft_busy.is_some() {
                    return;
                }
                if let Some(b) = s.backend.clone() {
                    s.wt_deep.draft_busy = Some(WalkthroughDraftAction::Attach);
                    b.walkthrough_draft(
                        attach_id.clone(),
                        WalkthroughDraftAction::Attach,
                        false,
                        None,
                    );
                }
            }),
        );
    }

    actions = actions.child(
        pill_button(
            t,
            "wt-draft-recover",
            if busy == Some(WalkthroughDraftAction::Recover) {
                "Recovering…"
            } else {
                "Recover draft"
            },
            Some(&icons::FILE_TEXT),
            false,
        )
        .on_press(move |s: &mut AppState| {
            if s.wt_deep.draft_busy.is_some() {
                return;
            }
            if let Some(b) = s.backend.clone() {
                s.wt_deep.draft_busy = Some(WalkthroughDraftAction::Recover);
                b.walkthrough_draft(
                    recover_id.clone(),
                    WalkthroughDraftAction::Recover,
                    false,
                    None,
                );
            }
        }),
    );

    let mut notice = card(t)
        .gap(10.0)
        .fill(t.amber_wash)
        .border(1.0, t.amber.alpha(0.5))
        .child(
            text("This walkthrough was interrupted")
                .font(font(14.5, 650.0))
                .color(t.amber_text),
        )
        .child(
            text(if audio_ready {
                "Continue recording, or turn the saved audio and screenshots into a finished document."
            } else {
                "Your screenshots are saved. Recover draft will look for the recording again, or you can attach a saved WAV file."
            })
            .font(font(12.5, 430.0).lh(18.5))
            .color(t.body)
            .wrap()
            .w_full(),
        )
        .child(actions);

    if let Some(err) = &s.wt_deep.draft_error {
        notice = notice.child(
            text(err.clone())
                .font(font(12.0, 500.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    let mut body = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    col()
                        .gap(4.0)
                        .child(heading(
                            t,
                            if detail.title.is_empty() {
                                "Interrupted Walkthrough"
                            } else {
                                &detail.title
                            },
                        ))
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(
                                    text(format!(
                                        "{} screenshot{}",
                                        detail.shot_count,
                                        if detail.shot_count == 1 { "" } else { "s" }
                                    ))
                                    .font(font(12.0, 450.0))
                                    .color(t.muted),
                                )
                                .child(if audio_ready {
                                    text(format!("· {}", fmt_clock(detail.duration_sec)))
                                        .font(font(12.0, 450.0))
                                        .color(t.muted)
                                } else {
                                    el()
                                })
                                .child(badge("Interrupted", t.amber_text, t.amber_wash)),
                        ),
                )
                .child(if !in_library {
                    icon_button(t, "wt-draft-close", "Close draft", &icons::X, t.muted, 30.0)
                        .on_press(|s: &mut AppState| {
                            s.selected_walkthrough = None;
                            s.wt_deep.synced_detail_id = None;
                        })
                } else {
                    el()
                }),
        )
        .child(notice);

    if !detail.shots.is_empty() {
        let mut thumbs = row().w_full().gap(10.0);
        for shot in detail.shots.iter().take(5) {
            let tile = if let Some(px) = s.media.pixels(&shot.id) {
                el().key(format!("draft-shot-{}", shot.id))
                    .size(132.0, 84.0)
                    .radius(8.0)
                    .pixels_fit(px, SurfaceFit::Fit)
                    .border(1.0, t.border)
            } else {
                el().key(format!("draft-shot-{}", shot.id))
                    .size(132.0, 84.0)
                    .radius(8.0)
                    .center()
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(badge(format!("#{}", shot.step_number), t.muted, t.surface))
            };
            thumbs = thumbs.child(tile);
        }
        body = body
            .child(section_label(t, "SAVED SCREENSHOTS"))
            .child(thumbs);
    }

    let delete_bar = if s.wt_deep.draft_delete_confirm {
        row()
            .gap(8.0)
            .center_y()
            .child(
                text("Delete this draft and its recording?")
                    .font(font(12.5, 500.0))
                    .color(t.muted),
            )
            .child(
                pill_button(t, "wt-draft-keep", "Keep draft", None, false).on_press(
                    |s: &mut AppState| {
                        s.wt_deep.draft_delete_confirm = false;
                    },
                ),
            )
            .child(
                danger_button(
                    t,
                    "wt-draft-del-yes",
                    "Delete permanently",
                    Some(&icons::TRASH),
                )
                .on_press(move |s: &mut AppState| {
                    s.wt_deep.draft_delete_confirm = false;
                    if let Some(b) = s.backend.clone() {
                        b.delete_walkthrough(delete_id.clone());
                    } else {
                        s.selected_walkthrough = None;
                    }
                }),
            )
    } else {
        row().child(
            danger_button(t, "wt-draft-del", "Delete draft", Some(&icons::TRASH)).on_press(
                |s: &mut AppState| {
                    s.wt_deep.draft_delete_confirm = true;
                },
            ),
        )
    };

    col()
        .key("wt-draft-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(body.child(divider(t)).child(delete_bar))
}

// ---------------------------------------------------------------------------
// Full Walkthrough Review & Write-up Storyboard View
// ---------------------------------------------------------------------------

fn review_view(
    s: &AppState,
    t: &Theme,
    detail: &UiWalkthroughDetail,
    in_library: bool,
    width: f32,
) -> El {
    let stacked = width < 660.0;
    let id = detail.id.clone();
    let versions = detail_versions(detail);
    let has_writeups = versions.len() > 1;
    let mode = s.wt_deep.effective_review_mode(detail);
    let active_ver = active_writeup_version(detail);
    let active_idx = versions
        .iter()
        .position(|v| v.version == active_ver)
        .unwrap_or(versions.len().saturating_sub(1));
    let current_version = &versions[active_idx];
    let selected_version = match mode {
        ReviewViewMode::Spoken => 1,
        ReviewViewMode::Writeup => active_ver,
    };

    let dirty = s.wt_deep.is_dirty(detail);
    let writing_here = s
        .wt_deep
        .writing_job
        .as_ref()
        .is_some_and(|j| j.id == detail.id)
        || s.walkthrough_writing;
    let busy = s.wt_deep.saving || s.wt_deep.copy_busy || s.wt_deep.send_busy || writing_here;

    let default_copy_fmt = parse_copy_format(&s.settings.walkthrough_default_export);
    let default_copy_lbl = if default_copy_fmt == WalkthroughCopyFormat::AgentTask {
        "Copy for agent".to_owned()
    } else {
        format!(
            "Copy {}",
            copy_format_label(&s.settings.walkthrough_default_export)
        )
    };
    let with_save = |action: &str| {
        if dirty {
            let mut chars = action.chars();
            match chars.next() {
                Some(first) => format!("Save & {}{}", first.to_lowercase(), chars.as_str()),
                None => "Save".to_owned(),
            }
        } else {
            action.to_owned()
        }
    };

    let included_count = if s.wt_deep.is_synced_with(detail) {
        s.wt_deep
            .draft_shots
            .iter()
            .filter(|r| r.shot.included)
            .count()
    } else {
        detail.shots.iter().filter(|sh| sh.included).count()
    };

    // Header top row: Title + RefChip + Mode switcher + Send to Agent + Library
    let mut title_row = row().w_full().gap(8.0).center_y().child(
        heading(
            t,
            if detail.title.is_empty() {
                "Walkthrough"
            } else {
                &detail.title
            },
        )
        .truncate()
        .grow(1.0),
    );
    if let Some(ref_code) = &detail.reference {
        title_row = title_row.child(ref_chip(s, t, "wt-rev", ref_code));
    }

    let mut top_controls = row().flex_wrap().gap(6.0).center_y();
    if has_writeups {
        let wid_switch = id.clone();
        top_controls = top_controls.child(
            row()
                .key("wt-mode-segment")
                .padding(3.0)
                .gap(3.0)
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    row()
                        .key("wt-mode-writeup")
                        .role("radio")
                        .label("AI Write-up view")
                        .checked(mode == ReviewViewMode::Writeup)
                        .focusable(true)
                        .px(10.0)
                        .h(26.0)
                        .center()
                        .radius(7.0)
                        .fill(if mode == ReviewViewMode::Writeup {
                            t.accent
                        } else {
                            Color::TRANSPARENT
                        })
                        .on_press(move |s: &mut AppState| {
                            if dirty || busy {
                                return;
                            }
                            if let Some(d) = s.selected_walkthrough.clone() {
                                s.wt_deep.ensure_synced(&d);
                                let ver = active_writeup_version(&d);
                                s.wt_deep.review_mode = ReviewViewMode::Writeup;
                                s.wt_deep.last_export = None;
                                if ver > 1
                                    && let Some(b) = s.backend.clone()
                                {
                                    b.get_walkthrough_writeup_screenshots(wid_switch.clone(), ver);
                                }
                            }
                        })
                        .child(text("Write-up").font(font(11.5, 620.0)).color(
                            if mode == ReviewViewMode::Writeup {
                                Color::WHITE
                            } else {
                                t.muted
                            },
                        )),
                )
                .child(
                    row()
                        .key("wt-mode-spoken")
                        .role("radio")
                        .label("As Spoken view")
                        .checked(mode == ReviewViewMode::Spoken)
                        .focusable(true)
                        .px(10.0)
                        .h(26.0)
                        .center()
                        .radius(7.0)
                        .fill(if mode == ReviewViewMode::Spoken {
                            t.accent
                        } else {
                            Color::TRANSPARENT
                        })
                        .on_press(move |s: &mut AppState| {
                            if dirty || busy {
                                return;
                            }
                            if let Some(d) = s.selected_walkthrough.clone() {
                                s.wt_deep.ensure_synced(&d);
                            }
                            s.wt_deep.review_mode = ReviewViewMode::Spoken;
                            s.wt_deep.last_export = None;
                        })
                        .child(text("Spoken").font(font(11.5, 620.0)).color(
                            if mode == ReviewViewMode::Spoken {
                                Color::WHITE
                            } else {
                                t.muted
                            },
                        )),
                ),
        );
    }

    top_controls = top_controls.child(
        pill_button(
            t,
            "wt-send-btn",
            "Send to",
            Some(&icons::SEND),
            s.walkthrough_ui.send_menu_open,
        )
        .on_press(|s: &mut AppState| {
            s.walkthrough_ui.send_menu_open = !s.walkthrough_ui.send_menu_open;
            s.wt_deep.send_selected_target = None;
            s.wt_deep.copy_menu_open = false;
            s.wt_deep.export_menu_open = false;
            s.wt_deep.more_menu_open = false;
            if s.walkthrough_ui.send_menu_open
                && let Some(b) = s.backend.clone()
            {
                s.wt_deep.send_loading_options = true;
                b.open_walkthrough_send_picker();
            }
        }),
    );

    if !in_library {
        top_controls = top_controls.child(
            pill_button(t, "wt-rev-open-lib", "Library", Some(&icons::FOLDER), false)
                .on_press(|s: &mut AppState| open_library(s)),
        );
    }

    // Primary action pill bar
    let copy_id = id.clone();
    let open_pdf_id = id.clone();
    let writeup_id = id.clone();
    let actions_bar = row()
        .w_full()
        .flex_wrap()
        .gap(6.0)
        .center_y()
        .child(
            pill_button(
                t,
                "wt-copy-primary",
                with_save(&default_copy_lbl),
                Some(&icons::COPY),
                true,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if busy {
                    return;
                }
                if dirty {
                    save_current_review(
                        s,
                        tx,
                        None,
                        AfterWalkthroughSave::Copy {
                            format: default_copy_fmt,
                            version: selected_version,
                        },
                    );
                } else if let Some(b) = s.backend.clone() {
                    s.wt_deep.copy_busy = true;
                    b.copy_walkthrough(copy_id.clone(), default_copy_fmt, Some(selected_version));
                } else {
                    s.toast(
                        copy_confirmation_message(default_copy_fmt),
                        ToastTone::Success,
                        tx,
                    );
                }
            }),
        )
        .child(
            pill_button(
                t,
                "wt-copy-as-toggle",
                "Copy as…",
                Some(&icons::CHEVRON_DOWN),
                s.wt_deep.copy_menu_open,
            )
            .on_press(|s: &mut AppState| {
                s.wt_deep.copy_menu_open = !s.wt_deep.copy_menu_open;
                s.wt_deep.export_menu_open = false;
                s.wt_deep.more_menu_open = false;
                s.walkthrough_ui.send_menu_open = false;
            }),
        )
        .child(
            pill_button(
                t,
                "wt-open-pdf-btn",
                "Open PDF",
                Some(&icons::EXTERNAL_LINK),
                false,
            )
            .help("Click to open PDF, or drag directly into another app")
            .drag_out(|s: &AppState| {
                s.wt_deep
                    .review_pdf_path
                    .as_ref()
                    .map(|p| DragItem::new().file(p))
            })
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if busy {
                    return;
                }
                if let Some(b) = s.backend.clone() {
                    s.wt_deep.copy_busy = true;
                    b.open_walkthrough_document(
                        open_pdf_id.clone(),
                        selected_version,
                        WalkthroughDocumentAction::OpenPdf,
                        false,
                    );
                } else {
                    s.toast("Opened walkthrough PDF", ToastTone::Info, tx);
                }
            }),
        )
        .child(
            pill_button(
                t,
                "wt-export-toggle",
                "Export…",
                Some(&icons::DOWNLOAD),
                s.wt_deep.export_menu_open,
            )
            .on_press(|s: &mut AppState| {
                s.wt_deep.export_menu_open = !s.wt_deep.export_menu_open;
                s.wt_deep.copy_menu_open = false;
                s.wt_deep.more_menu_open = false;
                s.walkthrough_ui.send_menu_open = false;
            }),
        )
        .child(if !has_writeups {
            pill_button(
                t,
                "wt-gen-first-wu",
                if writing_here {
                    "Writing…"
                } else {
                    "AI Write-up"
                },
                Some(&icons::WAND_SPARKLES),
                false,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if busy {
                    return;
                }
                let style_name = style_for_instructions(
                    &s.walkthrough_ui.writeup_prompt.text,
                    s.wt_deep.effective_styles(),
                )
                .map(|st| st.name.clone())
                .unwrap_or_else(|| "Walkthrough".to_owned());
                if dirty {
                    save_current_review(
                        s,
                        tx,
                        None,
                        AfterWalkthroughSave::RegenerateWriteup {
                            style: style_name,
                            custom_prompt: None,
                        },
                    );
                } else if let Some(b) = s.backend.clone() {
                    let op = next_writeup_operation_id();
                    s.walkthrough_writing = true;
                    s.wt_deep.local_writeup_op = Some(op.clone());
                    b.generate_walkthrough_writeup_op(writeup_id.clone(), style_name, None, op);
                }
            })
        } else {
            el().key("wt-gen-first-ph")
        })
        .child(el().grow(1.0))
        .child(
            pill_button(
                t,
                "wt-more-toggle",
                "More",
                Some(&icons::SLIDERS_HORIZONTAL),
                s.wt_deep.more_menu_open,
            )
            .on_press(|s: &mut AppState| {
                s.wt_deep.more_menu_open = !s.wt_deep.more_menu_open;
                s.wt_deep.copy_menu_open = false;
                s.wt_deep.export_menu_open = false;
                s.walkthrough_ui.send_menu_open = false;
            }),
        );

    let mut header = col()
        .key("wt-rev-header")
        .w_full()
        .px(20.0)
        .py(15.0)
        .gap(10.0)
        .child(
            (if stacked { col() } else { row().center_y() })
                .key("wt-rev-head-top")
                .w_full()
                .gap(10.0)
                .justify_between()
                .child(
                    col().grow(1.0).min_w(0.0).gap(4.0).child(title_row).child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(
                                text(format!(
                                    "{included_count} screenshot{} · {}",
                                    if included_count == 1 { "" } else { "s" },
                                    fmt_clock(detail.duration_sec)
                                ))
                                .font(font(12.0, 440.0))
                                .color(t.muted),
                            )
                            .child(badge(
                                if mode == ReviewViewMode::Writeup {
                                    "AI write-up"
                                } else {
                                    "As spoken"
                                },
                                if mode == ReviewViewMode::Writeup {
                                    t.purple_text
                                } else {
                                    t.muted
                                },
                                if mode == ReviewViewMode::Writeup {
                                    t.purple_wash
                                } else {
                                    t.field
                                },
                            )),
                    ),
                )
                .child(top_controls),
        )
        .child(actions_bar.key("wt-rev-actions-bar"));

    // Copy As format selector popover
    if s.wt_deep.copy_menu_open {
        let mut fmt_row = row().w_full().gap(6.0).center_y();
        for &(fmt, key_str, lbl) in COPY_FORMAT_CHOICES {
            let cid = id.clone();
            fmt_row = fmt_row.child(
                pill_button(
                    t,
                    format!("wt-copy-as-{key_str}"),
                    lbl,
                    Some(&icons::COPY),
                    fmt == default_copy_fmt,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.wt_deep.copy_menu_open = false;
                    if busy {
                        return;
                    }
                    if dirty {
                        save_current_review(
                            s,
                            tx,
                            None,
                            AfterWalkthroughSave::Copy {
                                format: fmt,
                                version: selected_version,
                            },
                        );
                    } else if let Some(b) = s.backend.clone() {
                        s.wt_deep.copy_busy = true;
                        b.copy_walkthrough(cid.clone(), fmt, Some(selected_version));
                    } else {
                        s.toast(copy_confirmation_message(fmt), ToastTone::Success, tx);
                    }
                }),
            );
        }
        header = header.child(
            col()
                .key("wt-copy-menu")
                .w_full()
                .padding(10.0)
                .gap(6.0)
                .radius(10.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(section_label(t, "COPY FORMAT TO CLIPBOARD"))
                .child(fmt_row),
        );
    }

    // Export format selector popover
    if s.wt_deep.export_menu_open {
        let mut exp_row = row().w_full().gap(6.0).center_y();
        for (fmt, lbl, ic) in [
            ("pdf", "Export PDF", &icons::FILE_TEXT),
            ("docx", "Export Word (DOCX)", &icons::FILE_TEXT),
            ("markdown", "Export Markdown", &icons::DOWNLOAD),
        ] {
            let eid = id.clone();
            exp_row = exp_row.child(
                pill_button(t, format!("wt-exp-v-{fmt}"), lbl, Some(ic), false).on_press(
                    move |s: &mut AppState, tx: &mut Tx| {
                        s.wt_deep.export_menu_open = false;
                        if dirty || busy {
                            s.toast("Save changes before exporting.", ToastTone::Warning, tx);
                            return;
                        }
                        if let Some(b) = s.backend.clone() {
                            s.wt_deep.copy_busy = true;
                            b.export_walkthrough_version(
                                eid.clone(),
                                fmt.to_owned(),
                                Some(selected_version),
                            );
                        } else {
                            s.toast(format!("Exported {lbl}"), ToastTone::Success, tx);
                        }
                    },
                ),
            );
        }
        header = header.child(
            col()
                .key("wt-export-menu")
                .w_full()
                .padding(10.0)
                .gap(6.0)
                .radius(10.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(section_label(t, "EXPORT SELECTED VERSION"))
                .child(exp_row),
        );
    }

    // Overflow "More" actions drawer
    if s.wt_deep.more_menu_open {
        let redo_id = id.clone();
        let redo_prompt_id = id.clone();
        let word_id = id.clone();
        let md_id = id.clone();
        let reveal_id = id.clone();
        let del_id = id.clone();

        let mut styles_row = row().w_full().gap(5.0).center_y();
        for st in s.wt_deep.effective_styles().iter().take(5) {
            let rid = id.clone();
            let sname = st.name.clone();
            let sinstr = st.instructions.clone();
            styles_row = styles_row.child(
                pill_button(
                    t,
                    format!("wt-redo-st-{}", st.id),
                    sname.clone(),
                    None,
                    false,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.wt_deep.more_menu_open = false;
                    if busy {
                        return;
                    }
                    if dirty {
                        save_current_review(
                            s,
                            tx,
                            None,
                            AfterWalkthroughSave::RegenerateWriteup {
                                style: sname.clone(),
                                custom_prompt: Some(sinstr.clone()),
                            },
                        );
                    } else if let Some(b) = s.backend.clone() {
                        let op = next_writeup_operation_id();
                        s.walkthrough_writing = true;
                        s.wt_deep.local_writeup_op = Some(op.clone());
                        b.generate_walkthrough_writeup_op(
                            rid.clone(),
                            sname.clone(),
                            Some(sinstr.clone()),
                            op,
                        );
                    }
                }),
            );
        }

        header = header.child(
            col()
                .key("wt-more-menu")
                .w_full()
                .padding(10.0)
                .gap(8.0)
                .radius(10.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(
                            pill_button(
                                t,
                                "wt-more-redo",
                                with_save(if has_writeups {
                                    "Redo AI write-up"
                                } else {
                                    "Generate AI write-up"
                                }),
                                Some(&icons::SPARKLES),
                                true,
                            )
                            .on_press(
                                move |s: &mut AppState, tx: &mut Tx| {
                                    s.wt_deep.more_menu_open = false;
                                    if busy {
                                        return;
                                    }
                                    let style_name = style_for_instructions(
                                        &s.walkthrough_ui.writeup_prompt.text,
                                        s.wt_deep.effective_styles(),
                                    )
                                    .map(|st| st.name.clone())
                                    .unwrap_or_else(|| "Walkthrough".to_owned());
                                    if dirty {
                                        save_current_review(
                                            s,
                                            tx,
                                            None,
                                            AfterWalkthroughSave::RegenerateWriteup {
                                                style: style_name,
                                                custom_prompt: None,
                                            },
                                        );
                                    } else if let Some(b) = s.backend.clone() {
                                        let op = next_writeup_operation_id();
                                        s.walkthrough_writing = true;
                                        s.wt_deep.local_writeup_op = Some(op.clone());
                                        b.generate_walkthrough_writeup_op(
                                            redo_id.clone(),
                                            style_name,
                                            None,
                                            op,
                                        );
                                    }
                                },
                            ),
                        )
                        .child(
                            pill_button(
                                t,
                                "wt-more-redo-prompt",
                                "Custom prompt…",
                                Some(&icons::EDIT),
                                false,
                            )
                            .on_press(move |s: &mut AppState| {
                                s.wt_deep.more_menu_open = false;
                                let cur = s.walkthrough_ui.writeup_prompt.text.clone();
                                s.wt_deep.open_prompt_modal(
                                    PromptModalMode::Redo,
                                    &cur,
                                    Some(redo_prompt_id.clone()),
                                );
                            }),
                        )
                        .child(
                            pill_button(
                                t,
                                "wt-more-word",
                                "Open Word",
                                Some(&icons::EXTERNAL_LINK),
                                false,
                            )
                            .drag_out(|s: &AppState| {
                                s.wt_deep
                                    .review_docx_path
                                    .as_ref()
                                    .map(|p| DragItem::new().file(p))
                            })
                            .on_press(move |s: &mut AppState| {
                                s.wt_deep.more_menu_open = false;
                                if let Some(b) = s.backend.clone() {
                                    b.open_walkthrough_document(
                                        word_id.clone(),
                                        selected_version,
                                        WalkthroughDocumentAction::OpenWord,
                                        false,
                                    );
                                }
                            }),
                        )
                        .child(
                            pill_button(t, "wt-more-md", "Open MD", Some(&icons::FILE_TEXT), false)
                                .drag_out(|s: &AppState| {
                                    s.wt_deep
                                        .review_md_path
                                        .as_ref()
                                        .map(|p| DragItem::new().file(p))
                                })
                                .on_press(move |s: &mut AppState| {
                                    s.wt_deep.more_menu_open = false;
                                    if let Some(b) = s.backend.clone() {
                                        b.open_walkthrough_document(
                                            md_id.clone(),
                                            selected_version,
                                            WalkthroughDocumentAction::OpenMarkdown,
                                            false,
                                        );
                                    }
                                }),
                        )
                        .child(
                            pill_button(
                                t,
                                "wt-more-reveal",
                                "Show in folder",
                                Some(&icons::FOLDER),
                                false,
                            )
                            .on_press(move |s: &mut AppState| {
                                s.wt_deep.more_menu_open = false;
                                if let Some(b) = s.backend.clone() {
                                    b.open_walkthrough_document(
                                        reveal_id.clone(),
                                        selected_version,
                                        WalkthroughDocumentAction::Reveal,
                                        false,
                                    );
                                }
                            }),
                        )
                        .child(el().grow(1.0))
                        .child(
                            danger_button(t, "wt-more-del", "Delete…", Some(&icons::TRASH))
                                .on_press(move |s: &mut AppState| {
                                    s.wt_deep.more_menu_open = false;
                                    s.wt_deep.delete_confirm_id = Some(del_id.clone());
                                }),
                        ),
                )
                .child(section_label(t, "WRITE UP AS STYLE"))
                .child(styles_row),
        );
    }

    // Send to Agent Popover (with real T3 Code recent threads + coding agents + folder picker)
    if s.walkthrough_ui.send_menu_open {
        header = header.child(review_send_popover(
            s,
            t,
            &id,
            selected_version,
            dirty,
            busy,
        ));
    }

    // Active AI write-up progress banner with Cancel button
    if let Some(job) = &s.wt_deep.writing_job
        && job.id == detail.id
    {
        header = header.child(writing_status_banner(s, t, job));
    } else if s.walkthrough_writing {
        let fallback_job = ow_walkthrough::write_up::WalkthroughWriting {
            id: detail.id.clone(),
            operation: s.wt_deep.local_writeup_op.clone().unwrap_or_default(),
            automatic: false,
            stopping: false,
            section: None,
        };
        header = header.child(writing_status_banner(s, t, &fallback_job));
    }

    // Last export confirmation banner
    if let Some(exp) = &s.wt_deep.last_export {
        let exp_path = exp.output_path.clone();
        let rev_id = id.clone();
        header = header.child(
            row()
                .key("wt-last-export")
                .w_full()
                .px(12.0)
                .py(8.0)
                .gap(8.0)
                .center_y()
                .justify_between()
                .radius(10.0)
                .fill(t.green_wash)
                .border(1.0, t.green.alpha(0.45))
                .child(
                    text(format!(
                        "Saved {} ({}) to {}",
                        exp.file_name,
                        format_bytes(exp.bytes_written),
                        exp.output_path
                    ))
                    .font(font(12.0, 500.0))
                    .color(t.green_text)
                    .truncate()
                    .grow(1.0),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(
                            pill_button(
                                t,
                                "wt-exp-copy-path",
                                "Copy path",
                                Some(&icons::COPY),
                                false,
                            )
                            .on_press(
                                move |s: &mut AppState, tx: &mut Tx| {
                                    s.copy_text("wt-exp-path", exp_path.clone(), tx);
                                },
                            ),
                        )
                        .child(
                            pill_button(t, "wt-exp-reveal", "Reveal", Some(&icons::FOLDER), false)
                                .on_press(move |s: &mut AppState| {
                                    if let Some(b) = s.backend.clone() {
                                        b.open_walkthrough_document(
                                            rev_id.clone(),
                                            selected_version,
                                            WalkthroughDocumentAction::Reveal,
                                            false,
                                        );
                                    }
                                }),
                        )
                        .child(
                            icon_button(t, "wt-exp-dismiss", "Dismiss", &icons::X, t.muted, 24.0)
                                .on_press(|s: &mut AppState| s.wt_deep.last_export = None),
                        ),
                ),
        );
    }

    let body = match mode {
        ReviewViewMode::Spoken => spoken_storyboard_body(s, t, detail, busy, stacked),
        ReviewViewMode::Writeup => writeup_storyboard_body(
            s,
            t,
            detail,
            &versions,
            active_idx,
            current_version,
            dirty,
            busy,
        ),
    };

    let mut root = panel(t)
        .key(if in_library {
            "wt-lib-review-panel"
        } else {
            "wt-storyboard-panel"
        })
        .child(header)
        .child(divider(t).key("wt-rev-div-1"))
        .child(
            col()
                .key(if in_library {
                    "wt-lib-review-scroll"
                } else {
                    "wt-storyboard-scroll"
                })
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(body),
        );

    // Floating Save / Discard Dirty Bar
    if dirty {
        let show_save_redo =
            mode == ReviewViewMode::Spoken && (s.settings.walkthrough_ai_writeup || has_writeups);
        let mut bar_actions = row()
            .flex_wrap()
            .gap(8.0)
            .center_y()
            .child(
                pill_button(t, "wt-dirty-discard", "Discard", None, false).on_press(
                    |s: &mut AppState| {
                        if let Some(d) = s.selected_walkthrough.clone() {
                            s.wt_deep.discard_draft(&d);
                        }
                    },
                ),
            )
            .child(
                pill_button(
                    t,
                    "wt-dirty-save",
                    if s.wt_deep.saving {
                        "Saving…"
                    } else {
                        "Save changes"
                    },
                    Some(&icons::SAVE),
                    !show_save_redo,
                )
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    if !s.wt_deep.saving {
                        save_current_review(
                            s,
                            tx,
                            Some("Saved storyboard changes"),
                            AfterWalkthroughSave::None,
                        );
                    }
                }),
            );
        if show_save_redo {
            bar_actions = bar_actions.child(
                pill_button(
                    t,
                    "wt-dirty-save-redo",
                    "Save & Redo AI write-up",
                    Some(&icons::SPARKLES),
                    true,
                )
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    if s.wt_deep.saving {
                        return;
                    }
                    let style_name = style_for_instructions(
                        &s.walkthrough_ui.writeup_prompt.text,
                        s.wt_deep.effective_styles(),
                    )
                    .map(|st| st.name.clone())
                    .unwrap_or_else(|| "Walkthrough".to_owned());
                    save_current_review(
                        s,
                        tx,
                        None,
                        AfterWalkthroughSave::RegenerateWriteup {
                            style: style_name,
                            custom_prompt: None,
                        },
                    );
                }),
            );
        }

        root = root.child(divider(t).key("wt-rev-div-dirty")).child(
            row()
                .key("wt-dirty-bar")
                .w_full()
                .flex_wrap()
                .gap(6.0)
                .px(20.0)
                .py(11.0)
                .center_y()
                .justify_between()
                .fill(t.amber_wash)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(icon(&icons::WARNING, 15.0).color(t.amber))
                        .child(
                            text("Unsaved changes")
                                .font(font(13.0, 650.0))
                                .color(t.amber_text),
                        ),
                )
                .child(bar_actions),
        );
    }

    root
}

// ---------------------------------------------------------------------------
// Spoken Storyboard Body (Reorder, Include/Exclude, Inline Narration + Tail)
// ---------------------------------------------------------------------------

fn spoken_storyboard_body(
    s: &AppState,
    t: &Theme,
    detail: &UiWalkthroughDetail,
    busy: bool,
    stacked: bool,
) -> El {
    let synced = s.wt_deep.is_synced_with(detail);
    let shot_count = if synced {
        s.wt_deep.draft_shots.len()
    } else {
        detail.shots.len()
    };

    let mut body = col()
        .key("wt-spoken-body")
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(
            text("Fix any words, move a row to reorder a screenshot with its narration, or switch a screenshot off to omit it. Original screenshots are kept.")
                .key("wt-spoken-hint")
                .font(font(12.0, 420.0).lh(17.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        );

    let has_versions = detail_versions(detail).len() > 1;
    if !has_versions && !detail.writeup_markdown.trim().is_empty() {
        let preview_md = markdown_preview_text(&detail.writeup_markdown);
        let copy_wid = detail.id.clone();
        let raw_md = detail.writeup_markdown.clone();
        body = body.child(
            card(t)
                .key(format!("wt-spoken-md-card-{}", detail.id))
                .gap(10.0)
                .child(
                    row()
                        .key("wt-spoken-md-hdr")
                        .w_full()
                        .flex_wrap()
                        .gap(6.0)
                        .center_y()
                        .justify_between()
                        .child(
                            row()
                                .key("wt-spoken-md-hdr-left")
                                .gap(8.0)
                                .center_y()
                                .child(section_label(t, "WRITE-UP PREVIEW"))
                                .child(badge("Markdown", t.purple_text, t.purple_wash)),
                        )
                        .child(
                            pill_button(
                                t,
                                "wt-spoken-copy-md",
                                "Copy Markdown",
                                Some(&icons::COPY),
                                false,
                            )
                            .on_press(
                                move |s: &mut AppState, tx: &mut Tx| {
                                    if let Some(b) = s.backend.clone() {
                                        s.wt_deep.copy_busy = true;
                                        b.copy_walkthrough(
                                            copy_wid.clone(),
                                            WalkthroughCopyFormat::Agent,
                                            Some(1),
                                        );
                                    } else {
                                        s.copy_text("wt-spoken-md", raw_md.clone(), tx);
                                    }
                                },
                            ),
                        ),
                )
                .child(divider(t).key("wt-spoken-md-rule"))
                .child(markdown_view(
                    t,
                    format!("wt-spoken-md-view-{}", detail.id),
                    &preview_md,
                )),
        );
    }

    if shot_count == 0 {
        body = body.child(empty_state(
            t,
            &icons::CAMERA,
            "No screenshots in this walkthrough",
            "You can still edit the narration below and generate an AI write-up.",
        ));
    } else {
        for idx in 0..shot_count {
            let shot = if synced {
                &s.wt_deep.draft_shots[idx].shot
            } else {
                &detail.shots[idx]
            };
            let fallback_narration = TextEdit::new(&shot.narration);
            let narration_edit = if synced {
                &s.wt_deep.draft_shots[idx].narration
            } else {
                &fallback_narration
            };

            let wid = detail.id.clone();
            let sid = shot.id.clone();
            let sid_toggle = sid.clone();
            let sid_edit = sid.clone();
            let sid_zoom = sid.clone();
            let sid_copy = sid.clone();
            let sid_narration = sid.clone();
            let wid_edit = wid.clone();
            let wid_zoom = wid.clone();
            let wid_copy = wid.clone();
            let included = shot.included;
            let accent = parse_hex_color(&shot.aspect_color, t.accent_soft);
            let shot_title = if shot.title.is_empty() {
                format!("Step {}", shot.step_number)
            } else {
                shot.title.clone()
            };
            let zoom_title = shot_title.clone();

            let thumb_img = if let Some(px) = s.media.pixels(&shot.id) {
                el().key(format!("sp-thumb-img-{sid}"))
                    .w(212.0)
                    .h(126.0)
                    .radius(10.0)
                    .pixels_fit(px, SurfaceFit::Fit)
                    .border(1.0, t.border)
            } else {
                el().key(format!("sp-thumb-empty-{sid}"))
                    .w(212.0)
                    .h(126.0)
                    .radius(10.0)
                    .center()
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(icon(&icons::CAMERA, 22.0).color(t.faint))
            };

            let thumb_col = col().w(212.0).gap(6.0).child(thumb_img).child(
                row()
                    .w_full()
                    .gap(4.0)
                    .child(
                        pill_button(
                            t,
                            format!("sp-markup-{sid}"),
                            "Markup",
                            Some(&icons::EDIT),
                            false,
                        )
                        .grow(1.0)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            let frame = s
                                .media
                                .get(&sid_edit)
                                .cloned()
                                .unwrap_or_else(|| make_demo_screenshot(idx as u8, 960, 600));
                            s.snap_session = Some(SnapSessionState::new(
                                SnapDestination::WalkthroughShot {
                                    walkthrough_id: wid_edit.clone(),
                                    shot_id: Some(sid_edit.clone()),
                                },
                                frame,
                                true,
                            ));
                            crate::windows::snap::open(s, tx);
                        }),
                    )
                    .child(
                        icon_button(
                            t,
                            format!("sp-zoom-{sid}"),
                            "View full-size screenshot",
                            &icons::MAXIMIZE,
                            t.text,
                            32.0,
                        )
                        .fill(t.field)
                        .border(1.0, t.border)
                        .on_press(move |s: &mut AppState| {
                            open_zoom_for_shot(
                                s,
                                wid_zoom.clone(),
                                1,
                                sid_zoom.clone(),
                                zoom_title.clone(),
                            );
                        }),
                    )
                    .child(
                        icon_button(
                            t,
                            format!("sp-copy-shot-{sid}"),
                            "Copy screenshot",
                            &icons::COPY,
                            t.text,
                            32.0,
                        )
                        .fill(t.field)
                        .border(1.0, t.border)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if let Some(b) = s.backend.clone() {
                                b.copy_walkthrough_screenshot(
                                    wid_copy.clone(),
                                    1,
                                    sid_copy.clone(),
                                );
                            } else {
                                s.toast("Screenshot copied.", ToastTone::Success, tx);
                            }
                        }),
                    ),
            );

            let grip_col = col()
                .w(28.0)
                .gap(4.0)
                .items_center()
                .child(
                    icon_button(
                        t,
                        format!("sp-up-{sid}"),
                        "Move step up",
                        &icons::ARROW_UP,
                        if idx == 0 { t.faint } else { t.muted },
                        26.0,
                    )
                    .on_press(move |s: &mut AppState| {
                        if busy || idx == 0 {
                            return;
                        }
                        if let Some(d) = s.selected_walkthrough.clone() {
                            s.wt_deep.ensure_synced(&d);
                            s.wt_deep.move_draft_shot(idx, -1);
                        }
                    }),
                )
                .child(
                    icon_button(
                        t,
                        format!("sp-dn-{sid}"),
                        "Move step down",
                        &icons::ARROW_DOWN,
                        if idx + 1 >= shot_count {
                            t.faint
                        } else {
                            t.muted
                        },
                        26.0,
                    )
                    .on_press(move |s: &mut AppState| {
                        if busy || idx + 1 >= shot_count {
                            return;
                        }
                        if let Some(d) = s.selected_walkthrough.clone() {
                            s.wt_deep.ensure_synced(&d);
                            s.wt_deep.move_draft_shot(idx, 1);
                        }
                    }),
                );

            let mut right_col = col().grow(1.0).min_w(0.0).gap(8.0).child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(6.0)
                    .center_y()
                    .justify_between()
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(badge(
                                if included {
                                    format!("Step {}", shot.step_number)
                                } else {
                                    "Omitted".to_owned()
                                },
                                if included { Color::WHITE } else { t.muted },
                                if included { accent } else { t.field },
                            ))
                            .child(
                                text(format!("at {}", fmt_clock(shot.timestamp_sec as u64)))
                                    .font(font(12.0, 460.0))
                                    .color(t.muted),
                            )
                            .child(if shot.window_title.is_empty() {
                                el()
                            } else {
                                badge(
                                    shot.window_title.chars().take(22).collect::<String>(),
                                    t.muted,
                                    t.field,
                                )
                                .help(shot.window_title.clone())
                            }),
                    )
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(
                                text("Include screenshot")
                                    .font(font(11.5, 480.0))
                                    .color(t.muted),
                            )
                            .child(switch(
                                t,
                                format!("sp-inc-{sid}"),
                                format!("Include screenshot {}", shot.step_number),
                                included,
                                move |s, _| {
                                    if busy {
                                        return;
                                    }
                                    if let Some(d) = s.selected_walkthrough.clone() {
                                        s.wt_deep.ensure_synced(&d);
                                        s.wt_deep.toggle_draft_shot(&sid_toggle);
                                    }
                                },
                            )),
                    ),
            );

            if !shot.agent_notes.is_empty() {
                right_col = right_col.child(agent_notes_box(t, &shot.agent_notes, &sid));
            }

            right_col = right_col.child(
                el().w_full()
                    .min_h(76.0)
                    .padding(9.0)
                    .radius(9.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(
                        text_input(narration_edit, font(13.0, 430.0).lh(19.0))
                            .key(format!("sp-narration-{sid}"))
                            .label(format!("Step {} narration", shot.step_number))
                            .w_full()
                            .color(t.text)
                            .placeholder("Add spoken narration or caption for this step…", t.faint)
                            .on_edit(move |s: &mut AppState| {
                                if let Some(d) = s.selected_walkthrough.clone() {
                                    s.wt_deep.ensure_synced(&d);
                                }
                                s.wt_deep.shot_narration_mut(&sid_narration)
                            }),
                    ),
            );

            if !shot.annotation_summary.is_empty() {
                right_col = right_col.child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(icon(&icons::EDIT, 12.0).color(t.accent_soft))
                        .child(
                            text(format!("Markup: {}", shot.annotation_summary))
                                .font(font(11.5, 480.0))
                                .color(t.muted),
                        ),
                );
            }

            let image_row = row().gap(12.0).child(grip_col).child(thumb_col);
            let layout = if stacked {
                col()
                    .w_full()
                    .gap(12.0)
                    .child(image_row)
                    .child(right_col.w_full())
            } else {
                image_row.w_full().child(right_col)
            };
            let mut row_card = card(t).key(format!("wt-shot-card-{sid}")).child(layout);
            if !included {
                row_card = row_card.opacity(0.62);
            }
            body = body.child(row_card);
        }
    }

    // Trailing agent notes & trailing narration editor
    if !detail.trailing_agent_notes.is_empty() {
        body = body.child(agent_notes_box(t, &detail.trailing_agent_notes, "trailing"));
    }

    let fallback_tail = TextEdit::new(&detail.trailing_narration);
    let tail_edit = if synced {
        &s.wt_deep.draft_tail
    } else {
        &fallback_tail
    };
    body = body.child(
        card(t)
            .key("wt-trailing-narration-card")
            .gap(8.0)
            .child(section_label(
                t,
                if shot_count > 0 {
                    "AFTER THE LAST SCREENSHOT"
                } else {
                    "NARRATION"
                },
            ))
            .child(
                el().w_full()
                    .min_h(82.0)
                    .padding(10.0)
                    .radius(9.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(
                        text_input(tail_edit, font(13.0, 430.0).lh(19.0))
                            .key("wt-tail-narration-input")
                            .label("Trailing narration")
                            .w_full()
                            .color(t.text)
                            .placeholder("Add narration after the last screenshot…", t.faint)
                            .on_edit(|s: &mut AppState| {
                                if let Some(d) = s.selected_walkthrough.clone() {
                                    s.wt_deep.ensure_synced(&d);
                                }
                                &mut s.wt_deep.draft_tail
                            }),
                    ),
            ),
    );

    body
}

fn agent_notes_box(t: &Theme, notes: &[String], key_suffix: &str) -> El {
    let mut box_col = col()
        .key(format!("wt-agent-notes-{key_suffix}"))
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(4.0)
        .radius(8.0)
        .fill(t.amber_wash)
        .border(1.0, t.amber.alpha(0.45))
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(icon(&icons::STICKY_NOTE, 12.0).color(t.amber))
                .child(
                    text("Note for the writer · Excluded from document")
                        .font(font(11.0, 650.0))
                        .color(t.amber_text),
                ),
        );
    for (i, n) in notes.iter().enumerate() {
        box_col = box_col.child(
            text(n.clone())
                .key(format!("wt-note-{key_suffix}-{i}"))
                .font(font(12.0, 430.0).lh(17.0))
                .color(t.body)
                .wrap()
                .w_full(),
        );
    }
    box_col
}

// ---------------------------------------------------------------------------
// AI Write-up Storyboard & Version Switcher (`WriteupStoryboard.tsx` parity)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn writeup_storyboard_body(
    s: &AppState,
    t: &Theme,
    detail: &UiWalkthroughDetail,
    versions: &[ow_walkthrough::desktop::UiWalkthroughWriteupVersion],
    active_idx: usize,
    current_version: &ow_walkthrough::desktop::UiWalkthroughWriteupVersion,
    dirty: bool,
    busy: bool,
) -> El {
    let wid = detail.id.clone();
    let ver = current_version.version;
    let total_writeups = versions.len().saturating_sub(1).max(1);
    let display_idx = active_idx.max(1);
    let prev_ver = (active_idx > 1).then(|| versions[active_idx - 1].version);
    let next_ver = (active_idx + 1 < versions.len()).then(|| versions[active_idx + 1].version);

    let prev_id = wid.clone();
    let next_id = wid.clone();
    let regen_id = wid.clone();
    let copy_md_id = wid.clone();

    let version_bar = row()
        .key("wt-wu-version-bar")
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .radius(12.0)
        .fill(t.surface)
        .border(1.0, t.border)
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(
                    icon_button(
                        t,
                        "wt-wu-ver-prev",
                        "Previous write-up version",
                        &icons::CHEVRON_LEFT,
                        if prev_ver.is_some() && !dirty && !busy {
                            t.text
                        } else {
                            t.faint
                        },
                        28.0,
                    )
                    .on_press(move |s: &mut AppState| {
                        if dirty || busy {
                            return;
                        }
                        if let Some(target_v) = prev_ver {
                            if let Some(b) = s.backend.clone() {
                                b.update_walkthrough(
                                    prev_id.clone(),
                                    active_version_patch(target_v),
                                    None,
                                    AfterWalkthroughSave::None,
                                );
                            } else if let Some(sel) = &mut s.selected_walkthrough {
                                sel.active_writeup_version = Some(target_v);
                                let cloned = sel.clone();
                                s.wt_deep.sync_from_detail(&cloned, false);
                            }
                        }
                    }),
                )
                .child(
                    text(format!("Version {display_idx} of {total_writeups}"))
                        .font(font(13.0, 650.0))
                        .color(t.text),
                )
                .child(badge(
                    current_version.style.clone(),
                    t.purple_text,
                    t.purple_wash,
                ))
                .child(
                    icon_button(
                        t,
                        "wt-wu-ver-next",
                        "Next write-up version",
                        &icons::CHEVRON_RIGHT,
                        if next_ver.is_some() && !dirty && !busy {
                            t.text
                        } else {
                            t.faint
                        },
                        28.0,
                    )
                    .on_press(move |s: &mut AppState| {
                        if dirty || busy {
                            return;
                        }
                        if let Some(target_v) = next_ver {
                            if let Some(b) = s.backend.clone() {
                                b.update_walkthrough(
                                    next_id.clone(),
                                    active_version_patch(target_v),
                                    None,
                                    AfterWalkthroughSave::None,
                                );
                            } else if let Some(sel) = &mut s.selected_walkthrough {
                                sel.active_writeup_version = Some(target_v);
                                let cloned = sel.clone();
                                s.wt_deep.sync_from_detail(&cloned, false);
                            }
                        }
                    }),
                ),
        )
        .child(
            row()
                .key("wt-wu-bar-actions")
                .gap(6.0)
                .center_y()
                .child({
                    let cur_view = if s.wt_deep.writeup_raw_mode {
                        WriteupDisplayMode::Raw
                    } else {
                        s.wt_deep.writeup_view_mode
                    };
                    let mut seg = row()
                        .key("wt-wu-view-seg")
                        .role("radiogroup")
                        .label("Write-up view mode")
                        .gap(2.0)
                        .padding(3.0)
                        .radius(9.0)
                        .fill(t.field)
                        .border(t.hairline(), t.border);
                    for (mode_opt, key_slug, lbl) in [
                        (WriteupDisplayMode::Preview, "preview", "Preview"),
                        (WriteupDisplayMode::Storyboard, "storyboard", "Storyboard"),
                        (WriteupDisplayMode::Raw, "raw", "Edit MD"),
                    ] {
                        let on = cur_view == mode_opt;
                        seg = seg.child(
                            row()
                                .key(format!("wt-wu-mode-{key_slug}"))
                                .role("radio")
                                .label(format!("Write-up {lbl}"))
                                .checked(on)
                                .focusable(true)
                                .h(26.0)
                                .px(10.0)
                                .center()
                                .radius(6.5)
                                .fill(if on { t.surface } else { Color::TRANSPARENT })
                                .hover_fill(if on { t.surface } else { t.hover })
                                .on_press(move |s: &mut AppState| {
                                    if let Some(d) = s.selected_walkthrough.clone() {
                                        s.wt_deep.ensure_synced(&d);
                                    }
                                    s.wt_deep.set_writeup_view_mode(mode_opt);
                                })
                                .child(
                                    text(lbl)
                                        .font(font(11.5, if on { 640.0 } else { 480.0 }))
                                        .color(if on { t.text } else { t.muted }),
                                ),
                        );
                    }
                    seg
                })
                .child(
                    pill_button(
                        t,
                        "wt-wu-regen",
                        if busy { "Writing…" } else { "Regenerate" },
                        Some(&icons::REFRESH),
                        false,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if busy {
                            return;
                        }
                        let style_name = style_for_instructions(
                            &s.walkthrough_ui.writeup_prompt.text,
                            s.wt_deep.effective_styles(),
                        )
                        .map(|st| st.name.clone())
                        .unwrap_or_else(|| "Walkthrough".to_owned());
                        if dirty {
                            save_current_review(
                                s,
                                tx,
                                None,
                                AfterWalkthroughSave::RegenerateWriteup {
                                    style: style_name,
                                    custom_prompt: None,
                                },
                            );
                        } else if let Some(b) = s.backend.clone() {
                            let op = next_writeup_operation_id();
                            s.walkthrough_writing = true;
                            s.wt_deep.local_writeup_op = Some(op.clone());
                            b.generate_walkthrough_writeup_op(
                                regen_id.clone(),
                                style_name,
                                None,
                                op,
                            );
                        }
                    }),
                )
                .child(
                    pill_button(
                        t,
                        "wt-wu-copy-md",
                        "Copy Markdown",
                        Some(&icons::COPY),
                        true,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if busy {
                            return;
                        }
                        if dirty {
                            save_current_review(
                                s,
                                tx,
                                None,
                                AfterWalkthroughSave::Copy {
                                    format: WalkthroughCopyFormat::Agent,
                                    version: ver,
                                },
                            );
                        } else if let Some(b) = s.backend.clone() {
                            s.wt_deep.copy_busy = true;
                            b.copy_walkthrough(
                                copy_md_id.clone(),
                                WalkthroughCopyFormat::Agent,
                                Some(ver),
                            );
                        } else {
                            let md = version_markdown(
                                s.selected_walkthrough.as_ref().expect("selected"),
                                ver,
                            );
                            s.copy_text("wt-wu-md", md, tx);
                        }
                    }),
                ),
        );

    let mut body = col()
        .key("wt-writeup-body")
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(version_bar);

    if let Some(err) = &s.wt_deep.writeup_screenshots_error {
        body = body.child(
            text(format!("Couldn't load screenshots: {err}"))
                .font(font(12.0, 500.0))
                .color(t.red_text),
        );
    }

    let synced = s.wt_deep.is_synced_with(detail) && s.wt_deep.synced_writeup_version == Some(ver);
    let view_mode = if s.wt_deep.writeup_raw_mode {
        WriteupDisplayMode::Raw
    } else {
        s.wt_deep.writeup_view_mode
    };

    if view_mode == WriteupDisplayMode::Raw {
        let fallback_raw = TextEdit::new(&current_version.markdown);
        let raw_edit = if synced {
            &s.wt_deep.draft_writeup_raw
        } else {
            &fallback_raw
        };
        let live_preview_md = markdown_preview_text(&raw_edit.text);
        return body
            .child(
                el().key(format!("wt-wu-raw-box-{ver}"))
                    .w_full()
                    .min_h(300.0)
                    .padding(12.0)
                    .radius(12.0)
                    .fill(t.field)
                    .border(t.hairline(), t.border)
                    .child(
                        text_input(raw_edit, font(13.0, 430.0).lh(20.0))
                            .key(format!("wt-wu-raw-{ver}"))
                            .label("Write-up Markdown")
                            .w_full()
                            .color(t.text)
                            .placeholder("Write-up Markdown…", t.faint)
                            .on_edit(|s: &mut AppState| {
                                if let Some(d) = s.selected_walkthrough.clone() {
                                    s.wt_deep.ensure_synced(&d);
                                }
                                &mut s.wt_deep.draft_writeup_raw
                            }),
                    ),
            )
            .child(
                card(t)
                    .key(format!("wt-wu-raw-preview-card-{ver}"))
                    .gap(10.0)
                    .child(
                        row()
                            .key("wt-wu-raw-preview-hdr")
                            .w_full()
                            .center_y()
                            .justify_between()
                            .child(section_label(t, "RENDERED PREVIEW"))
                            .child(badge("Live Markdown", t.purple_text, t.purple_wash)),
                    )
                    .child(divider(t).key("wt-wu-raw-preview-rule"))
                    .child(markdown_view(
                        t,
                        format!("wt-wu-raw-preview-md-{ver}"),
                        &live_preview_md,
                    )),
            );
    }

    // Visual Write-up rows (shared between Rendered Preview and Editable Storyboard)
    let mut temp_key = 900_000u64;
    let fallback_rows = if synced {
        Vec::new()
    } else {
        split_writeup_rows(&current_version.markdown, &mut temp_key)
    };
    let rows = if synced {
        s.wt_deep.draft_writeup_rows.as_slice()
    } else {
        fallback_rows.as_slice()
    };
    let row_count = rows.len();
    let resolved_shots = s.wt_deep.writeup_screenshots.get(&(wid.clone(), ver));

    if view_mode == WriteupDisplayMode::Preview {
        if rows.is_empty() {
            let preview_md = markdown_preview_text(&current_version.markdown);
            return body.child(
                card(t)
                    .key(format!("wt-wu-prev-empty-{ver}"))
                    .gap(10.0)
                    .child(markdown_view(
                        t,
                        format!("wt-wu-prev-full-{ver}"),
                        &preview_md,
                    )),
            );
        }

        for (idx, wu_row) in rows.iter().enumerate() {
            let row_key = wu_row.key;
            let target_stem = wu_row
                .target
                .as_deref()
                .and_then(|name| name.strip_suffix(".png").or(Some(name)));

            let matched_pic = target_stem.and_then(|stem| {
                resolved_shots.and_then(|list| list.iter().find(|p| p.id == stem))
            });

            let px_opt = if let Some(pic) = matched_pic {
                let wu_media_key = format!("wu:{wid}:{ver}:{}", pic.id);
                s.media
                    .pixels(&wu_media_key)
                    .or_else(|| pic.shot_id.as_deref().and_then(|sid| s.media.pixels(sid)))
            } else if let Some(stem) = target_stem {
                detail
                    .shots
                    .iter()
                    .find(|sh| {
                        sh.id == stem
                            || sh
                                .image_path
                                .as_deref()
                                .is_some_and(|p| p.ends_with(&format!("{stem}.png")))
                    })
                    .and_then(|sh| s.media.pixels(&sh.id))
            } else {
                None
            };

            let shot_id_for_actions = matched_pic
                .map(|p| p.id.clone())
                .or_else(|| target_stem.map(str::to_owned));

            let prose_trimmed = wu_row.words.text.trim();
            let mut section_card = card(t).key(format!("wu-prev-row-{row_key}")).gap(12.0);

            if !prose_trimmed.is_empty() {
                section_card = section_card.child(markdown_view(
                    t,
                    format!("wu-prev-md-{row_key}"),
                    prose_trimmed,
                ));
            }

            if let Some(pic_id) = shot_id_for_actions {
                let zoom_wid = wid.clone();
                let zoom_sid = pic_id.clone();
                let zoom_title = format!("{pic_id}.png");
                let copy_wid = wid.clone();
                let copy_sid = pic_id.clone();
                let shot_frame = if let Some(px) = px_opt {
                    el().key(format!("wu-prev-img-{row_key}"))
                        .role("button")
                        .label(format!("Open full screenshot for section {}", idx + 1))
                        .focusable(true)
                        .w_full()
                        .h(260.0)
                        .radius(10.0)
                        .pixels_fit(px, SurfaceFit::Fit)
                        .fill(t.field)
                        .border(t.hairline(), t.border)
                        .on_press(move |s: &mut AppState| {
                            open_zoom_for_shot(
                                s,
                                zoom_wid.clone(),
                                ver,
                                zoom_sid.clone(),
                                zoom_title.clone(),
                            );
                        })
                } else {
                    el().key(format!("wu-prev-img-ph-{row_key}"))
                        .role("button")
                        .label(format!("Open full screenshot for section {}", idx + 1))
                        .focusable(true)
                        .w_full()
                        .h(120.0)
                        .radius(10.0)
                        .center()
                        .fill(t.field)
                        .border(t.hairline(), t.border)
                        .on_press(move |s: &mut AppState| {
                            open_zoom_for_shot(
                                s,
                                zoom_wid.clone(),
                                ver,
                                zoom_sid.clone(),
                                zoom_title.clone(),
                            );
                        })
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(icon(&icons::CAMERA, 15.0).color(t.muted))
                                .child(
                                    text(format!("{pic_id}.png · Click to view full size"))
                                        .font(font(12.0, 500.0))
                                        .color(t.muted),
                                ),
                        )
                };

                section_card =
                    section_card.child(
                        col()
                            .key(format!("wu-prev-media-{row_key}"))
                            .w_full()
                            .gap(6.0)
                            .child(shot_frame)
                            .child(
                                row()
                                    .key(format!("wu-prev-media-bar-{row_key}"))
                                    .w_full()
                                    .center_y()
                                    .justify_between()
                                    .child(
                                        text(format!("{pic_id}.png"))
                                            .font(font(11.5, 500.0))
                                            .color(t.faint),
                                    )
                                    .child(
                                        row()
                                            .gap(6.0)
                                            .child(
                                                pill_button(
                                                    t,
                                                    format!("wu-prev-copy-{row_key}"),
                                                    "Copy screenshot",
                                                    Some(&icons::COPY),
                                                    false,
                                                )
                                                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                                    if let Some(b) = s.backend.clone() {
                                                        b.copy_walkthrough_screenshot(
                                                            copy_wid.clone(),
                                                            ver,
                                                            copy_sid.clone(),
                                                        );
                                                    } else {
                                                        s.toast(
                                                            "Screenshot copied.",
                                                            ToastTone::Success,
                                                            tx,
                                                        );
                                                    }
                                                }),
                                            )
                                            .child(
                                                pill_button(
                                                    t,
                                                    format!("wu-prev-edit-{row_key}"),
                                                    "Edit section",
                                                    Some(&icons::EDIT),
                                                    false,
                                                )
                                                .on_press(|s: &mut AppState| {
                                                    if let Some(d) = s.selected_walkthrough.clone()
                                                    {
                                                        s.wt_deep.ensure_synced(&d);
                                                    }
                                                    s.wt_deep.set_writeup_view_mode(
                                                        WriteupDisplayMode::Storyboard,
                                                    );
                                                }),
                                            ),
                                    ),
                            ),
                    );
            }

            body = body.child(section_card);
        }

        return body;
    }

    for (idx, wu_row) in rows.iter().enumerate() {
        let row_key = wu_row.key;
        let target_stem = wu_row
            .target
            .as_deref()
            .and_then(|name| name.strip_suffix(".png").or(Some(name)));

        let matched_pic = target_stem
            .and_then(|stem| resolved_shots.and_then(|list| list.iter().find(|p| p.id == stem)));

        let px_opt = if let Some(pic) = matched_pic {
            let wu_media_key = format!("wu:{wid}:{ver}:{}", pic.id);
            s.media
                .pixels(&wu_media_key)
                .or_else(|| pic.shot_id.as_deref().and_then(|sid| s.media.pixels(sid)))
        } else if let Some(stem) = target_stem {
            detail
                .shots
                .iter()
                .find(|sh| {
                    sh.id == stem
                        || sh
                            .image_path
                            .as_deref()
                            .is_some_and(|p| p.ends_with(&format!("{stem}.png")))
                })
                .and_then(|sh| s.media.pixels(&sh.id))
        } else {
            None
        };

        let shot_id_for_actions = matched_pic
            .map(|p| p.id.clone())
            .or_else(|| target_stem.map(str::to_owned));

        let preview_col = if let Some(pic_id) = shot_id_for_actions {
            let zoom_wid = wid.clone();
            let zoom_sid = pic_id.clone();
            let zoom_title = format!("{pic_id}.png");
            let copy_wid = wid.clone();
            let copy_sid = pic_id.clone();
            let img_box = if let Some(px) = px_opt {
                el().key(format!("wu-img-{row_key}"))
                    .role("button")
                    .label(format!("Open full screenshot for section {}", idx + 1))
                    .focusable(true)
                    .w(204.0)
                    .h(120.0)
                    .radius(10.0)
                    .pixels_fit(px, SurfaceFit::Fit)
                    .border(1.0, t.border)
                    .on_press(move |s: &mut AppState| {
                        open_zoom_for_shot(
                            s,
                            zoom_wid.clone(),
                            ver,
                            zoom_sid.clone(),
                            zoom_title.clone(),
                        );
                    })
            } else {
                el().key(format!("wu-img-ph-{row_key}"))
                    .role("button")
                    .label(format!("Open full screenshot for section {}", idx + 1))
                    .focusable(true)
                    .w(204.0)
                    .h(120.0)
                    .radius(10.0)
                    .center()
                    .fill(t.field)
                    .border(1.0, t.border)
                    .on_press(move |s: &mut AppState| {
                        open_zoom_for_shot(
                            s,
                            zoom_wid.clone(),
                            ver,
                            zoom_sid.clone(),
                            zoom_title.clone(),
                        );
                    })
                    .child(
                        text(format!("{pic_id}.png"))
                            .font(font(11.5, 500.0))
                            .color(t.muted),
                    )
            };
            col().w(204.0).gap(5.0).child(img_box).child(
                row().w_full().gap(4.0).child(
                    pill_button(
                        t,
                        format!("wu-copy-shot-{row_key}"),
                        "Copy shot",
                        Some(&icons::COPY),
                        false,
                    )
                    .grow(1.0)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if let Some(b) = s.backend.clone() {
                            b.copy_walkthrough_screenshot(copy_wid.clone(), ver, copy_sid.clone());
                        } else {
                            s.toast("Screenshot copied.", ToastTone::Success, tx);
                        }
                    }),
                ),
            )
        } else {
            el().key(format!("wu-noimg-{row_key}"))
                .w(204.0)
                .h(84.0)
                .radius(10.0)
                .center()
                .fill(t.field.alpha(0.6))
                .border(1.0, t.border)
                .child(
                    text(if wu_row.image_line.is_empty() {
                        "Text section"
                    } else {
                        "Screenshot unavailable"
                    })
                    .font(font(11.5, 450.0))
                    .color(t.faint),
                )
        };

        let grip_col = col()
            .w(28.0)
            .gap(4.0)
            .items_center()
            .child(
                icon_button(
                    t,
                    format!("wu-up-{row_key}"),
                    "Move section up",
                    &icons::ARROW_UP,
                    if idx == 0 { t.faint } else { t.muted },
                    26.0,
                )
                .on_press(move |s: &mut AppState| {
                    if busy || idx == 0 {
                        return;
                    }
                    if let Some(d) = s.selected_walkthrough.clone() {
                        s.wt_deep.ensure_synced(&d);
                        s.wt_deep.move_writeup_row(idx, -1);
                    }
                }),
            )
            .child(
                icon_button(
                    t,
                    format!("wu-dn-{row_key}"),
                    "Move section down",
                    &icons::ARROW_DOWN,
                    if idx + 1 >= row_count {
                        t.faint
                    } else {
                        t.muted
                    },
                    26.0,
                )
                .on_press(move |s: &mut AppState| {
                    if busy || idx + 1 >= row_count {
                        return;
                    }
                    if let Some(d) = s.selected_walkthrough.clone() {
                        s.wt_deep.ensure_synced(&d);
                        s.wt_deep.move_writeup_row(idx, 1);
                    }
                }),
            );

        body = body.child(
            card(t).key(format!("wu-row-{row_key}")).child(
                row()
                    .w_full()
                    .gap(12.0)
                    .child(grip_col)
                    .child(preview_col)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(6.0)
                            .child(badge(
                                format!("Section {}", idx + 1),
                                t.purple_text,
                                t.purple_wash,
                            ))
                            .child(
                                el().w_full()
                                    .min_h(88.0)
                                    .padding(9.0)
                                    .radius(9.0)
                                    .fill(t.field)
                                    .border(1.0, t.border)
                                    .child(
                                        text_input(&wu_row.words, font(13.0, 430.0).lh(19.0))
                                            .key(format!("wu-text-{row_key}"))
                                            .label(format!("Section {} markdown", idx + 1))
                                            .w_full()
                                            .color(t.text)
                                            .placeholder("Add section text…", t.faint)
                                            .on_edit(move |s: &mut AppState| {
                                                if let Some(d) = s.selected_walkthrough.clone() {
                                                    s.wt_deep.ensure_synced(&d);
                                                }
                                                s.wt_deep.writeup_row_mut(row_key)
                                            }),
                                    ),
                            ),
                    ),
            ),
        );
    }

    body
}

// ---------------------------------------------------------------------------
// Walkthrough Send Popover (with Real `walkthrough_send_threads` T3 Code list)
// ---------------------------------------------------------------------------

fn review_send_popover(
    s: &AppState,
    t: &Theme,
    id: &str,
    version: u32,
    dirty: bool,
    busy: bool,
) -> El {
    let mut box_col = col()
        .key("wt-send-popover")
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(10.0)
        .fill(t.field)
        .border(1.0, t.border_strong);

    if let Some(target) = s.wt_deep.send_selected_target.clone() {
        let name = agent_display_label(&target);
        box_col = box_col.child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    pill_button(
                        t,
                        "wt-send-back",
                        if target == "t3" {
                            "Back · New T3 Code thread".to_owned()
                        } else {
                            format!("Back · {name}")
                        },
                        Some(&icons::CHEVRON_LEFT),
                        false,
                    )
                    .on_press(|s: &mut AppState| s.wt_deep.send_selected_target = None),
                )
                .child(
                    icon_button(t, "wt-send-close-2", "Close", &icons::X, t.muted, 24.0)
                        .on_press(|s: &mut AppState| s.walkthrough_ui.send_menu_open = false),
                ),
        );

        let mut places: Vec<(String, String)> = Vec::new();
        if let Some(opts) = &s.walkthrough_ui.send_options {
            for p in &opts.projects {
                places.push((p.title.clone(), p.folder.clone()));
            }
            if target != "t3" {
                for folder in &opts.recent_folders {
                    let lbl = std::path::Path::new(folder)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(folder)
                        .to_owned();
                    places.push((lbl, folder.clone()));
                }
            }
        }
        for (idx, (title, folder)) in places.into_iter().enumerate() {
            let sid = id.to_owned();
            let tgt = target.clone();
            let disp = name.clone();
            let folder_sub = folder.clone();
            box_col = box_col.child(
                row()
                    .key(format!("wt-send-folder-{idx}"))
                    .role("button")
                    .label(format!("Send to {title}"))
                    .focusable(true)
                    .w_full()
                    .px(10.0)
                    .py(7.0)
                    .gap(8.0)
                    .center_y()
                    .radius(8.0)
                    .fill(t.surface)
                    .border(1.0, t.border)
                    .hover_fill(t.hover)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if busy {
                            return;
                        }
                        let dest = WalkthroughSendDestination {
                            target: tgt.clone(),
                            folder: folder.clone(),
                            thread_id: String::new(),
                            thread_title: String::new(),
                            remember: false,
                        };
                        if dirty {
                            save_current_review(
                                s,
                                tx,
                                None,
                                AfterWalkthroughSave::SendToAgent {
                                    version,
                                    destination: dest,
                                    display_name: disp.clone(),
                                },
                            );
                        } else if let Some(b) = s.backend.clone() {
                            s.wt_deep.send_busy = true;
                            s.toast(format!("Sending to {disp}…"), ToastTone::Info, tx);
                            b.send_walkthrough_to_agent_checked(
                                sid.clone(),
                                version,
                                dest,
                                disp.clone(),
                            );
                        } else {
                            s.walkthrough_ui.send_menu_open = false;
                            s.toast(
                                format!("Sent walkthrough to {disp}"),
                                ToastTone::Success,
                                tx,
                            );
                        }
                    })
                    .child(icon(&icons::FOLDER, 14.0).color(t.accent_soft))
                    .child(text(title).font(font(12.5, 560.0)).color(t.text))
                    .child(
                        text(folder_sub)
                            .font(font(11.0, 400.0))
                            .color(t.faint)
                            .truncate()
                            .grow(1.0),
                    ),
            );
        }

        if target != "t3" {
            let sid = id.to_owned();
            let tgt = target.clone();
            let disp = name.clone();
            let manual_sid = id.to_owned();
            let manual_tgt = target;
            let manual_disp = name;
            box_col = box_col
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .child(el().grow(1.0).child(single_line_input(
                            t,
                            "wt-send-folder",
                            "Or enter folder path…",
                            &s.walkthrough_ui.send_folder_input,
                            |s| &mut s.walkthrough_ui.send_folder_input,
                        )))
                        .child(
                            pill_button(t, "wt-send-manual-go", "Send", Some(&icons::SEND), true)
                                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                    let folder =
                                        s.walkthrough_ui.send_folder_input.text.trim().to_owned();
                                    if folder.is_empty() {
                                        s.toast(
                                            "Enter or choose a folder path.",
                                            ToastTone::Warning,
                                            tx,
                                        );
                                        return;
                                    }
                                    let dest = WalkthroughSendDestination {
                                        target: manual_tgt.clone(),
                                        folder,
                                        thread_id: String::new(),
                                        thread_title: String::new(),
                                        remember: true,
                                    };
                                    if let Some(b) = s.backend.clone() {
                                        s.wt_deep.send_busy = true;
                                        b.send_walkthrough_to_agent_checked(
                                            manual_sid.clone(),
                                            version,
                                            dest,
                                            manual_disp.clone(),
                                        );
                                    }
                                }),
                        ),
                )
                .child(
                    pill_button(
                        t,
                        "wt-send-browse",
                        "Choose a folder…",
                        Some(&icons::PLUS),
                        false,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.pick_walkthrough_send_folder(
                                tgt.clone(),
                                disp.clone(),
                                sid.clone(),
                                version,
                            );
                        }
                    }),
                );
        }
        return box_col;
    }

    // Root Send menu: T3 Code (New thread + recent open threads) + Coding Agents
    box_col = box_col.child(
        row()
            .w_full()
            .justify_between()
            .center_y()
            .child(section_label(t, "SEND WALKTHROUGH TO AGENT"))
            .child(
                row()
                    .gap(4.0)
                    .child(
                        icon_button(
                            t,
                            "wt-send-refresh-threads",
                            "Refresh agents & threads",
                            &icons::REFRESH,
                            t.muted,
                            24.0,
                        )
                        .on_press(|s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                s.wt_deep.send_loading_options = true;
                                b.open_walkthrough_send_picker();
                            }
                        }),
                    )
                    .child(
                        icon_button(t, "wt-send-close", "Close", &icons::X, t.muted, 24.0)
                            .on_press(|s: &mut AppState| s.walkthrough_ui.send_menu_open = false),
                    ),
            ),
    );

    if s.wt_deep.send_loading_options && s.walkthrough_ui.send_options.is_none() {
        return box_col.child(
            text("Looking for coding agents and T3 Code threads…")
                .font(font(12.0, 440.0))
                .color(t.muted),
        );
    }

    if let Some(err) = &s.wt_deep.send_error {
        box_col = box_col.child(text(err.clone()).font(font(12.0, 500.0)).color(t.red_text));
    }

    let opts = s.walkthrough_ui.send_options.as_ref();
    let has_t3 = opts.is_some_and(|o| o.t3);
    if has_t3 {
        box_col = box_col.child(
            row()
                .gap(6.0)
                .center_y()
                .child(text("T3 CODE").font(font(10.5, 700.0)).color(t.faint))
                .child(badge("Recent Threads", t.accent_soft, t.tint)),
        );
        if opts.is_some_and(|o| !o.projects.is_empty()) {
            box_col = box_col.child(
                pill_button(
                    t,
                    "wt-send-t3-new",
                    "New thread in project…",
                    Some(&icons::PLUS),
                    false,
                )
                .on_press(|s: &mut AppState| {
                    s.wt_deep.send_selected_target = Some("t3".to_owned());
                }),
            );
        }
        if s.wt_deep.send_loading_threads {
            box_col = box_col.child(
                text("Looking for open threads…")
                    .font(font(11.5, 430.0))
                    .color(t.muted),
            );
        } else if s.wt_deep.send_threads.is_empty() {
            let msg = s
                .wt_deep
                .send_threads_error
                .as_deref()
                .unwrap_or("No open T3 Code threads.");
            box_col = box_col.child(text(msg).font(font(11.5, 430.0)).color(t.faint));
        } else {
            for thread in &s.wt_deep.send_threads {
                let sid = id.to_owned();
                let folder = thread.project.folder.clone();
                let tid = thread.id.clone();
                let ttitle = thread.title.clone();
                let label = format!("{} · {}", thread.title, thread.project.title);
                box_col = box_col.child(
                    row()
                        .key(format!("wt-t3-thread-{}", thread.id))
                        .role("button")
                        .label(format!("Send to T3 thread {label}"))
                        .focusable(true)
                        .w_full()
                        .px(10.0)
                        .h(32.0)
                        .gap(8.0)
                        .center_y()
                        .radius(8.0)
                        .fill(t.surface)
                        .border(1.0, t.border)
                        .hover_fill(t.hover)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if busy {
                                return;
                            }
                            let dest = WalkthroughSendDestination {
                                target: "t3".to_owned(),
                                folder: folder.clone(),
                                thread_id: tid.clone(),
                                thread_title: ttitle.clone(),
                                remember: false,
                            };
                            if dirty {
                                save_current_review(
                                    s,
                                    tx,
                                    None,
                                    AfterWalkthroughSave::SendToAgent {
                                        version,
                                        destination: dest,
                                        display_name: "T3 Code".to_owned(),
                                    },
                                );
                            } else if let Some(b) = s.backend.clone() {
                                s.wt_deep.send_busy = true;
                                s.toast("Sending to T3 Code…", ToastTone::Info, tx);
                                b.send_walkthrough_to_agent_checked(
                                    sid.clone(),
                                    version,
                                    dest,
                                    "T3 Code".to_owned(),
                                );
                            }
                        })
                        .child(badge(thread.state.clone(), t.accent_soft, t.tint))
                        .child(
                            text(label)
                                .font(font(12.0, 520.0))
                                .color(t.text)
                                .truncate()
                                .grow(1.0),
                        ),
                );
            }
        }
    }

    let agents: Vec<String> = opts
        .map(|o| o.agents.clone())
        .filter(|a| !a.is_empty())
        .unwrap_or_else(|| vec!["claude_code".into(), "codex".into(), "opencode_cli".into()]);
    let mut agent_row = row().w_full().gap(6.0).center_y();
    for ag in agents {
        let tgt = ag.clone();
        let lbl = agent_display_label(&ag);
        agent_row = agent_row.child(
            pill_button(
                t,
                format!("wt-send-ag-{ag}"),
                lbl,
                Some(&icons::TERMINAL),
                false,
            )
            .on_press(move |s: &mut AppState| {
                s.wt_deep.send_selected_target = Some(tgt.clone());
            }),
        );
    }

    box_col
        .child(text("NEW SESSION").font(font(10.5, 700.0)).color(t.faint))
        .child(agent_row)
}

// ---------------------------------------------------------------------------
// Modals: Library, Prompt & Styles Editor, Screenshot Zoom, Confirmations
// ---------------------------------------------------------------------------

fn walkthrough_library_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let modal_w = (w - 32.0).min(1140.0);
    let modal_h = (h - 32.0).min(780.0);
    let stacked = modal_w < 790.0;

    let query = s.wt_deep.library_query.text.trim().to_ascii_lowercase();
    let filtered: Vec<&UiWalkthroughSummary> = s
        .walkthroughs
        .iter()
        .filter(|item| {
            if query.is_empty() {
                return true;
            }
            item.title.to_ascii_lowercase().contains(&query)
                || item
                    .reference
                    .as_deref()
                    .is_some_and(|r| r.to_ascii_lowercase().contains(&query))
                || item.created_at.to_ascii_lowercase().contains(&query)
                || item.status.to_ascii_lowercase().contains(&query)
        })
        .collect();

    let selected_id = s
        .wt_deep
        .library_selected_id
        .as_deref()
        .or_else(|| s.selected_walkthrough.as_ref().map(|d| d.id.as_str()));
    let cur_dirty = s
        .selected_walkthrough
        .as_ref()
        .is_some_and(|d| s.wt_deep.is_dirty(d));

    let mut list_col = col().w_full().gap(6.0);
    if filtered.is_empty() {
        list_col = list_col.child(
            text(if s.wt_deep.library_loading {
                "Loading…"
            } else {
                "No walkthroughs found"
            })
            .font(font(12.5, 450.0))
            .color(t.muted)
            .px(8.0)
            .py(18.0),
        );
    } else {
        for item in filtered {
            let wid = item.id.clone();
            let active = selected_id == Some(item.id.as_str());
            let mut title_line = row().w_full().gap(6.0).center_y().child(
                text(if item.title.is_empty() {
                    "Untitled Walkthrough".to_owned()
                } else {
                    item.title.clone()
                })
                .font(font(12.5, 620.0))
                .color(t.text)
                .truncate()
                .grow(1.0),
            );
            if let Some(rc) = &item.reference {
                title_line = title_line.child(ref_chip(s, t, "wt-libm", rc));
            }
            let mut meta_line = row().w_full().gap(6.0).center_y();
            if item.status == "interrupted" {
                meta_line = meta_line.child(badge("Interrupted", t.amber_text, t.amber_wash));
            } else if item.written_up {
                meta_line = meta_line.child(badge("Write-up", t.purple_text, t.purple_wash));
            }
            meta_line = meta_line.child(
                text(format!(
                    "{} shots · {} · {}",
                    item.shot_count,
                    fmt_clock(item.duration_sec),
                    short_timestamp(&item.created_at)
                ))
                .font(font(11.0, 420.0))
                .color(t.faint)
                .truncate(),
            );

            list_col = list_col.child(
                col()
                    .key(format!("lib-modal-item-{}", item.id))
                    .role("button")
                    .label(format!("Select walkthrough {}", item.title))
                    .focusable(true)
                    .w_full()
                    .padding(10.0)
                    .gap(5.0)
                    .radius(10.0)
                    .fill(if active { t.tint } else { t.field })
                    .border(
                        1.0,
                        if active {
                            t.accent.alpha(0.65)
                        } else {
                            t.border
                        },
                    )
                    .hover_fill(if active { t.tint } else { t.hover })
                    .on_press(move |s: &mut AppState| {
                        if s.wt_deep.library_selected_id.as_deref() == Some(wid.as_str()) {
                            return;
                        }
                        if cur_dirty {
                            s.wt_deep.pending_library_action =
                                Some(PendingLibraryAction::Select(wid.clone()));
                        } else {
                            s.wt_deep.library_selected_id = Some(wid.clone());
                            if let Some(b) = s.backend.clone() {
                                b.load_walkthrough_detail_full(wid.clone());
                            }
                        }
                    })
                    .child(title_line)
                    .child(meta_line),
            );
        }
    }

    // Retention policy picker
    let cur_days = s.wt_deep.retention.as_ref().map_or(0, |r| r.days);
    let mut ret_row = row().w_full().gap(4.0);
    for &(days, lbl) in RETENTION_PRESETS {
        let on = cur_days == days;
        ret_row = ret_row.child(
            row()
                .key(format!("wt-ret-{days}"))
                .role("radio")
                .label(format!("Keep walkthroughs {lbl}"))
                .checked(on)
                .focusable(true)
                .grow(1.0)
                .h(26.0)
                .center()
                .radius(7.0)
                .fill(if on { t.tint } else { t.field })
                .border(1.0, if on { t.accent.alpha(0.6) } else { t.border })
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if cur_days == days {
                        return;
                    }
                    if days > 0 {
                        s.wt_deep.pending_library_action = Some(PendingLibraryAction::Retention {
                            days,
                            label: lbl.to_owned(),
                        });
                    } else if let Some(policy) = s.wt_deep.retention.clone()
                        && let Some(b) = s.backend.clone()
                    {
                        s.wt_deep.library_loading = true;
                        b.set_walkthrough_retention(policy, 0);
                    } else {
                        s.toast("Retention set to Forever", ToastTone::Success, tx);
                    }
                })
                .child(
                    text(lbl)
                        .font(font(10.0, if on { 650.0 } else { 460.0 }))
                        .color(if on { t.accent_soft } else { t.muted }),
                ),
        );
    }

    let left_rail = col()
        .w(310.0)
        .h_full()
        .padding(14.0)
        .gap(10.0)
        .fill(t.rail)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(text("Walkthroughs").font(font(14.0, 650.0)).color(t.text))
                        .child(badge(format!("{}", s.walkthroughs.len()), t.muted, t.field)),
                )
                .child(
                    icon_button(
                        t,
                        "wt-lib-refresh",
                        "Refresh library",
                        &icons::REFRESH,
                        t.muted,
                        28.0,
                    )
                    .on_press(move |s: &mut AppState| {
                        if cur_dirty {
                            s.wt_deep.pending_library_action = Some(PendingLibraryAction::Refresh);
                        } else if let Some(b) = s.backend.clone() {
                            b.refresh_walkthroughs();
                            b.walkthrough_retention();
                            b.walkthrough_styles();
                        }
                    }),
                ),
        )
        .child(search_field(
            t,
            "wt-lib-search",
            "Search walkthroughs…",
            &s.wt_deep.library_query,
            |s| &mut s.wt_deep.library_query,
            Some(|s, _| s.wt_deep.library_query = TextEdit::new("")),
        ))
        .child(
            col()
                .key("wt-lib-list-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(list_col),
        )
        .child(divider(t))
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .child(section_label(t, "KEEP WALKTHROUGHS"))
                        .child(badge(
                            if cur_days == 0 {
                                "Forever".to_owned()
                            } else {
                                format!("{cur_days}d")
                            },
                            t.accent_soft,
                            t.tint,
                        )),
                )
                .child(ret_row),
        );

    let right_stage = if let Some(detail) = &s.selected_walkthrough {
        if detail.status == "interrupted" {
            draft_recovery_view(s, t, detail, true)
        } else if matches!(detail.status.as_str(), "ready" | "completed") {
            review_view(
                s,
                t,
                detail,
                true,
                if stacked { modal_w } else { modal_w - 311.0 },
            )
        } else {
            col().w_full().h_full().center().child(empty_state(
                t,
                &icons::CAMERA,
                "Walkthrough in progress",
                "Finish this walkthrough to review its storyboard here.",
            ))
        }
    } else {
        col().w_full().h_full().center().child(empty_state(
            t,
            &icons::FOLDER,
            "Select a walkthrough",
            "Choose a walkthrough from the left list to inspect, edit, or export it.",
        ))
    };

    let body = if stacked {
        col()
            .key("wt-lib-narrow-scroll")
            .w_full()
            .h_full()
            .scroll(ScrollSpec::default())
            .child(
                col()
                    .w_full()
                    .child(left_rail.w_full().h(316.0))
                    .child(right_stage.w_full().h(650.0)),
            )
    } else {
        row()
            .w_full()
            .h_full()
            .child(left_rail)
            .child(el().w(1.0).h_full().fill(t.border))
            .child(right_stage.grow(1.0).min_w(0.0).h_full())
    };

    modal_shell(
        t,
        "wt-library-modal",
        "Walkthrough Library",
        (modal_w, modal_h),
        |s, _| {
            let dirty = s
                .selected_walkthrough
                .as_ref()
                .is_some_and(|d| s.wt_deep.is_dirty(d));
            if dirty {
                s.wt_deep.pending_library_action = Some(PendingLibraryAction::Close);
            } else {
                s.wt_deep.library_open = false;
            }
        },
        body,
    )
}

fn prompt_styles_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(pm) = &s.wt_deep.prompt_modal else {
        return el();
    };
    let modal_w = (w - 80.0).clamp(460.0, 620.0);
    let modal_h = (h - 80.0).clamp(400.0, 560.0);
    let styles = s.wt_deep.effective_styles();
    let current_style = style_for_instructions(&pm.instructions_input.text, styles);
    let is_default_style = current_style
        .zip(styles.first())
        .is_some_and(|(cur, first)| cur.id == first.id);

    let title = match pm.mode {
        PromptModalMode::Redo => "Redo AI Write-up",
        _ if pm.naming => "Save as Write-up Style",
        PromptModalMode::Edit | PromptModalMode::New => "Walkthrough Write-up Prompt & Styles",
    };

    let subtitle = match pm.mode {
        PromptModalMode::Redo => {
            "Use these instructions once. Your default prompt for future walkthroughs stays unchanged."
        }
        _ if pm.naming => "Saving an existing style name replaces that style.",
        _ => "Tell the writer how to structure your screenshots and spoken narration.",
    };

    let mut content = col().w_full().padding(20.0).gap(12.0).child(
        text(subtitle)
            .font(font(12.0, 430.0).lh(17.0))
            .color(t.muted)
            .wrap()
            .w_full(),
    );

    if pm.deleting_confirm {
        let name = current_style
            .map(|st| st.name.as_str())
            .unwrap_or("this style");
        content = content.child(
            card(t)
                .fill(t.red_wash)
                .border(1.0, t.red.alpha(0.45))
                .gap(8.0)
                .child(
                    text(format!(
                        "Delete the style “{name}”? Its words will stay in your current prompt."
                    ))
                    .font(font(13.0, 520.0))
                    .color(t.text)
                    .wrap()
                    .w_full(),
                ),
        );
    } else {
        if !pm.naming {
            let mut preset_row = row().w_full().gap(5.0);
            for st in styles.iter().take(5) {
                let on = current_style.is_some_and(|c| c.id == st.id);
                let sid = st.id.clone();
                let instr = st.instructions.clone();
                preset_row = preset_row.child(
                    pill_button(t, format!("pm-preset-{sid}"), st.name.clone(), None, on).on_press(
                        move |s: &mut AppState| {
                            if let Some(m) = &mut s.wt_deep.prompt_modal {
                                m.selected_style_id = Some(sid.clone());
                                m.instructions_input = TextEdit::new(&instr);
                                m.deleting_confirm = false;
                                m.error = None;
                            }
                        },
                    ),
                );
            }
            content = content
                .child(section_label(t, "START FROM STYLE"))
                .child(preset_row);
        }

        if pm.naming || pm.mode == PromptModalMode::Redo {
            content = content
                .child(section_label(
                    t,
                    if pm.mode == PromptModalMode::Redo {
                        "NAME TO SAVE AS A STYLE (OPTIONAL)"
                    } else {
                        "STYLE NAME"
                    },
                ))
                .child(single_line_input(
                    t,
                    "pm-style-name",
                    "e.g. Support runbook…",
                    &pm.name_input,
                    |s| {
                        if let Some(m) = &mut s.wt_deep.prompt_modal {
                            &mut m.name_input
                        } else {
                            &mut s.wt_deep.fallback_edit
                        }
                    },
                ));
        }

        content = content
            .child(section_label(
                t,
                if pm.mode == PromptModalMode::Redo {
                    "WHAT SHOULD THE WRITE-UP BE?"
                } else {
                    "INSTRUCTIONS"
                },
            ))
            .child(
                el().w_full()
                    .h(148.0)
                    .padding(10.0)
                    .radius(10.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(
                        text_input(&pm.instructions_input, font(13.0, 430.0).lh(19.0))
                            .key("pm-instructions")
                            .label("Write-up instructions")
                            .w_full()
                            .color(t.text)
                            .placeholder(
                                "Describe how the AI should organize your walkthrough…",
                                t.faint,
                            )
                            .on_edit(|s: &mut AppState| {
                                if let Some(m) = &mut s.wt_deep.prompt_modal {
                                    &mut m.instructions_input
                                } else {
                                    &mut s.wt_deep.fallback_edit
                                }
                            }),
                    ),
            );

        if pm.mode == PromptModalMode::Edit && !pm.naming {
            let mut helpers = row().w_full().gap(8.0).center_y();
            if current_style.is_some() && !is_default_style {
                helpers = helpers.child(
                    danger_button(t, "pm-delete-style", "Delete style…", Some(&icons::TRASH))
                        .on_press(|s: &mut AppState| {
                            if let Some(m) = &mut s.wt_deep.prompt_modal {
                                m.deleting_confirm = true;
                            }
                        }),
                );
            }
            if current_style.is_none() && !pm.instructions_input.text.trim().is_empty() {
                helpers = helpers.child(
                    pill_button(
                        t,
                        "pm-save-as-style",
                        "Save as style…",
                        Some(&icons::PLUS),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        if let Some(m) = &mut s.wt_deep.prompt_modal {
                            m.naming = true;
                            m.error = None;
                        }
                    }),
                );
            }
            content = content.child(helpers);
        }
    }

    if let Some(err) = &pm.error {
        content = content.child(
            text(err.clone())
                .font(font(12.0, 500.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    let primary_label = if pm.deleting_confirm {
        "Delete style"
    } else if pm.mode == PromptModalMode::Redo {
        "Redo write-up"
    } else if pm.naming {
        "Save style"
    } else {
        "Save"
    };

    let del_style_id = current_style.map(|st| st.id.clone());
    let footer = row()
        .w_full()
        .px(20.0)
        .py(12.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .child(
            text(if pm.saving { "Saving…" } else { "" })
                .font(font(11.5, 450.0))
                .color(t.muted),
        )
        .child(
            row()
                .gap(8.0)
                .child(pill_button(t, "pm-cancel", "Cancel", None, false).on_press(
                    |s: &mut AppState| {
                        if let Some(m) = &mut s.wt_deep.prompt_modal {
                            if m.deleting_confirm {
                                m.deleting_confirm = false;
                                return;
                            }
                            if m.mode == PromptModalMode::Edit && m.naming {
                                m.naming = false;
                                m.name_input = TextEdit::new("");
                                m.error = None;
                                return;
                            }
                        }
                        s.wt_deep.prompt_modal = None;
                    },
                ))
                .child(if pm.deleting_confirm {
                    danger_button(t, "pm-confirm-del", primary_label, Some(&icons::TRASH)).on_press(
                        move |s: &mut AppState, tx: &mut Tx| {
                            let Some(id) = del_style_id.clone() else {
                                return;
                            };
                            if let Some(b) = s.backend.clone() {
                                if let Some(m) = &mut s.wt_deep.prompt_modal {
                                    m.saving = true;
                                }
                                b.edit_walkthrough_prompt(PromptEdit::Delete { id }, false, None);
                            } else {
                                s.wt_deep.styles.retain(|st| st.id != id);
                                if let Some(m) = &mut s.wt_deep.prompt_modal {
                                    m.deleting_confirm = false;
                                }
                                s.toast("Deleted style", ToastTone::Info, tx);
                            }
                        },
                    )
                } else {
                    pill_button(t, "pm-submit", primary_label, Some(&icons::SAVE), true).on_press(
                        |s: &mut AppState, tx: &mut Tx| {
                            let Some(m) = &mut s.wt_deep.prompt_modal else {
                                return;
                            };
                            let words = m.instructions_input.text.trim().to_owned();
                            let name = m.name_input.text.trim().to_owned();
                            let mode = m.mode;
                            let naming = m.naming;
                            let redo_wid = m.redo_walkthrough_id.clone();

                            if words.is_empty() && (naming || mode == PromptModalMode::Redo) {
                                m.error = Some("Enter instructions for the write-up.".to_owned());
                                return;
                            }
                            if naming && name.is_empty() {
                                m.error = Some("Give the style a name.".to_owned());
                                return;
                            }

                            if let Some(b) = s.backend.clone() {
                                m.saving = true;
                                match mode {
                                    PromptModalMode::Redo => {
                                        let style_label = if !name.is_empty() {
                                            name.clone()
                                        } else {
                                            style_for_instructions(&words, &s.wt_deep.styles)
                                                .map(|st| st.name.clone())
                                                .unwrap_or_else(|| "Your own".to_owned())
                                        };
                                        if !name.is_empty() {
                                            let redo_tuple = redo_wid
                                                .map(|wid| (wid, style_label, words.clone()));
                                            b.edit_walkthrough_prompt(
                                                PromptEdit::Save {
                                                    name,
                                                    instructions: words,
                                                    preserve_prompt: true,
                                                },
                                                true,
                                                redo_tuple,
                                            );
                                        } else {
                                            s.wt_deep.prompt_modal = None;
                                            if let Some(wid) = redo_wid {
                                                let op = next_writeup_operation_id();
                                                s.walkthrough_writing = true;
                                                s.wt_deep.local_writeup_op = Some(op.clone());
                                                b.generate_walkthrough_writeup_op(
                                                    wid,
                                                    style_label,
                                                    Some(words),
                                                    op,
                                                );
                                            }
                                        }
                                    }
                                    PromptModalMode::New => {
                                        b.edit_walkthrough_prompt(
                                            PromptEdit::Save {
                                                name,
                                                instructions: words,
                                                preserve_prompt: false,
                                            },
                                            true,
                                            None,
                                        );
                                    }
                                    PromptModalMode::Edit => {
                                        if naming {
                                            b.edit_walkthrough_prompt(
                                                PromptEdit::Save {
                                                    name,
                                                    instructions: words,
                                                    preserve_prompt: false,
                                                },
                                                false,
                                                None,
                                            );
                                        } else {
                                            b.edit_walkthrough_prompt(
                                                PromptEdit::Use {
                                                    instructions: words,
                                                },
                                                true,
                                                None,
                                            );
                                        }
                                    }
                                }
                            } else {
                                s.walkthrough_ui.writeup_prompt = TextEdit::new(&words);
                                s.wt_deep.prompt_modal = None;
                                s.toast("Saved write-up instructions", ToastTone::Success, tx);
                            }
                        },
                    )
                }),
        );

    let body = col()
        .w_full()
        .h_full()
        .child(
            col()
                .key("pm-body-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(content),
        )
        .child(divider(t))
        .child(footer);

    modal_shell(
        t,
        "wt-prompt-modal",
        title,
        (modal_w, modal_h),
        |s, _| s.wt_deep.prompt_modal = None,
        body,
    )
}

fn screenshot_zoom_modal(s: &AppState, t: &Theme, zoom: &ZoomShotState, [w, h]: [f32; 2]) -> El {
    let modal_w = (w - 64.0).clamp(520.0, 980.0);
    let modal_h = (h - 64.0).clamp(400.0, 720.0);
    let wid = zoom.walkthrough_id.clone();
    let ver = zoom.version;
    let sid = zoom.shot_id.clone();

    let stage = if let Some(err) = &zoom.error {
        col().w_full().grow(1.0).center().child(
            text(format!("Couldn't open screenshot: {err}"))
                .font(font(13.0, 500.0))
                .color(t.red_text),
        )
    } else if zoom.loading {
        col().w_full().grow(1.0).center().child(
            text("Loading full-resolution screenshot…")
                .font(font(13.0, 500.0))
                .color(t.muted),
        )
    } else if let Some(px) = s
        .media
        .pixels(&zoom.media_key)
        .or_else(|| s.media.pixels(&zoom.shot_id))
    {
        el().w_full()
            .grow(1.0)
            .min_h(0.0)
            .padding(14.0)
            .pixels_fit(px, SurfaceFit::Fit)
    } else {
        col().w_full().grow(1.0).center().child(
            text("Screenshot preview unavailable.")
                .font(font(13.0, 500.0))
                .color(t.muted),
        )
    };

    let body = col()
        .w_full()
        .h_full()
        .child(stage)
        .child(divider(t))
        .child(
            row()
                .w_full()
                .px(18.0)
                .py(11.0)
                .gap(8.0)
                .center_y()
                .justify_between()
                .child(
                    text(zoom.title.clone())
                        .font(font(12.0, 500.0))
                        .color(t.muted),
                )
                .child(
                    row()
                        .gap(8.0)
                        .child(
                            pill_button(
                                t,
                                "wt-zoom-copy",
                                "Copy Screenshot",
                                Some(&icons::COPY),
                                true,
                            )
                            .on_press(
                                move |s: &mut AppState, tx: &mut Tx| {
                                    if let Some(b) = s.backend.clone() {
                                        b.copy_walkthrough_screenshot(
                                            wid.clone(),
                                            ver,
                                            sid.clone(),
                                        );
                                    } else {
                                        s.toast("Screenshot copied.", ToastTone::Success, tx);
                                    }
                                },
                            ),
                        )
                        .child(
                            pill_button(t, "wt-zoom-close", "Close", None, false).on_press(
                                |s: &mut AppState| {
                                    s.wt_deep.zoom_shot = None;
                                },
                            ),
                        ),
                ),
        );

    modal_shell(
        t,
        "wt-zoom-modal",
        format!("Screenshot · {}", zoom.title),
        (modal_w, modal_h),
        |s, _| s.wt_deep.zoom_shot = None,
        body,
    )
}

fn delete_confirm_modal(_s: &AppState, t: &Theme, id: &str) -> El {
    let del_id = id.to_owned();
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(16.0)
        .child(
            text("Delete this walkthrough and all of its saved screenshots and documents permanently?")
                .font(font(13.0, 440.0).lh(19.0))
                .color(t.body)
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "wt-del-cancel", "Cancel", None, false).on_press(
                        |s: &mut AppState| {
                            s.wt_deep.delete_confirm_id = None;
                        },
                    ),
                )
                .child(
                    danger_button(t, "wt-del-confirm", "Delete walkthrough", Some(&icons::TRASH))
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.wt_deep.delete_confirm_id = None;
                            if let Some(b) = s.backend.clone() {
                                b.delete_walkthrough(del_id.clone());
                            } else {
                                s.walkthroughs.retain(|w| w.id != del_id);
                                if s.selected_walkthrough
                                    .as_ref()
                                    .is_some_and(|w| w.id == del_id)
                                {
                                    s.selected_walkthrough = None;
                                }
                                s.toast("Walkthrough deleted", ToastTone::Info, tx);
                            }
                        }),
                ),
        );

    modal_shell(
        t,
        "wt-delete-confirm-modal",
        "Delete walkthrough?",
        (440.0, 196.0),
        |s, _| s.wt_deep.delete_confirm_id = None,
        body,
    )
}

fn library_confirm_modal(s: &AppState, t: &Theme, pending: &PendingLibraryAction) -> El {
    let is_retention = matches!(pending, PendingLibraryAction::Retention { .. });
    let title = if is_retention {
        "Keep walkthroughs"
    } else {
        "Discard unsaved changes?"
    };
    let msg = match pending {
        PendingLibraryAction::Retention { label, .. } => format!(
            "Delete completed walkthroughs older than {} now and at each startup? Interrupted drafts and standalone screenshots are kept.",
            label.to_lowercase()
        ),
        _ => {
            let cur_title = s
                .selected_walkthrough
                .as_ref()
                .map_or("this walkthrough", |d| d.title.as_str());
            format!("Unsaved changes to “{cur_title}” will be discarded.")
        }
    };
    let confirm_lbl = if is_retention {
        "Delete expired walkthroughs"
    } else {
        "Discard changes"
    };
    let action_clone = pending.clone();

    let body = col()
        .w_full()
        .padding(20.0)
        .gap(16.0)
        .child(
            text(msg)
                .font(font(13.0, 440.0).lh(19.0))
                .color(t.body)
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "wt-lib-cfm-cancel", "Cancel", None, false).on_press(
                        |s: &mut AppState| {
                            s.wt_deep.pending_library_action = None;
                        },
                    ),
                )
                .child(
                    danger_button(t, "wt-lib-cfm-ok", confirm_lbl, None).on_press(
                        move |s: &mut AppState| {
                            s.wt_deep.pending_library_action = None;
                            if let Some(d) = s.selected_walkthrough.clone() {
                                s.wt_deep.discard_draft(&d);
                            }
                            match action_clone.clone() {
                                PendingLibraryAction::Close => {
                                    s.wt_deep.library_open = false;
                                }
                                PendingLibraryAction::Select(id) => {
                                    s.wt_deep.library_selected_id = Some(id.clone());
                                    if let Some(b) = s.backend.clone() {
                                        b.load_walkthrough_detail_full(id);
                                    }
                                }
                                PendingLibraryAction::Refresh => {
                                    if let Some(b) = s.backend.clone() {
                                        b.refresh_walkthroughs();
                                        b.walkthrough_retention();
                                        b.walkthrough_styles();
                                    }
                                }
                                PendingLibraryAction::Retention { days, .. } => {
                                    if let Some(policy) = s.wt_deep.retention.clone()
                                        && let Some(b) = s.backend.clone()
                                    {
                                        s.wt_deep.library_loading = true;
                                        b.set_walkthrough_retention(policy, days);
                                    }
                                }
                            }
                        },
                    ),
                ),
        );

    modal_shell(
        t,
        "wt-lib-confirm-modal",
        title,
        (460.0, 210.0),
        |s, _| s.wt_deep.pending_library_action = None,
        body,
    )
}
