//! Full-parity Walkthrough Capture, Storyboard Review & Library screen wired directly to
//! `AppController`: Auto Mode, Capture Delay presets, Snap Mode picker, AI Writer agent & style
//! configuration, real GPU `Pixels` screenshot thumbnails, inline GPU Markup Editor launch,
//! Floating Column & Live Ink toggles, Send to Agent handoff, and MD/DOCX/PDF export.

use crate::app_models::{InkSessionState, SnapDestination, SnapSessionState};
use crate::icons;
use crate::media::make_demo_screenshot;
use crate::state::{AppState, ToastTone};
use crate::theme::{Theme, font, parse_hex_color};
use crate::widgets::{
    badge, card, danger_button, divider, empty_state, fmt_clock, heading, icon_button, panel,
    pill_button, section_label, short_timestamp, single_line_input, switch,
};
use ow_app::controller::UiAppSettingsPatch;
use ow_automation::actions::walkthrough::Destination as WalkthroughSendDestination;
use ow_walkthrough::desktop::{LiveBoardEdit, UiWalkthroughDetail, UiWalkthroughSummary};
use rune::{Color, El, ScrollSpec, SurfaceFit, Tx, col, el, icon, row, text, text_input};

#[must_use]
pub fn overlay_modal(_s: &AppState, _t: &Theme, _size: [f32; 2]) -> Option<El> {
    None
}

#[must_use]
pub fn view(s: &AppState, t: &Theme, wide: bool, _content_w: f32) -> El {
    let board = storyboard_pane(s, t);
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
                    .w(340.0)
                    .h_full()
                    .scroll(ScrollSpec::default())
                    .child(left_column(s, t).w(340.0)),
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
                    .child(board.w_full().min_h(480.0))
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

fn controls_card(s: &AppState, t: &Theme) -> El {
    let live = s.walkthrough_recording;
    let paused = s.walkthrough_paused;
    let active_id = s
        .active_walkthrough
        .as_ref()
        .map(|w| w.id.clone())
        .unwrap_or_default();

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
                        let title = s.walkthrough_title_input.text.trim().to_string();
                        let auto = s.walkthrough_ui.auto_mode;
                        if let Some(b) = s.backend.clone() {
                            b.start_interactive_walkthrough(title, auto);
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
                                    b.capture_snap_frame(SnapDestination::Standalone, false);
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
                                s.ink_session = Some(InkSessionState::new(
                                    wid,
                                    s.walkthrough_ui.auto_mode,
                                    s.walkthrough_ui.capture_delay_secs,
                                ));
                                crate::windows::ink::open(s, tx);
                            }
                        }),
                    ),
            );
    } else {
        let snap_id = active_id.clone();
        let ink_id = active_id.clone();
        let pause_id = active_id.clone();
        let finish_id = active_id;
        c = c
            .child(
                pill_button(
                    t,
                    "wt-snap-btn",
                    "Snap Screenshot Step",
                    Some(&icons::CAMERA),
                    true,
                )
                .w_full()
                .h(44.0)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if let Some(b) = s.backend.clone() {
                        if s.walkthrough_ui.snap_mode == "region" {
                            b.capture_snap_frame(
                                SnapDestination::WalkthroughShot {
                                    walkthrough_id: snap_id.clone(),
                                    shot_id: None,
                                },
                                false,
                            );
                        } else {
                            b.snap_walkthrough(snap_id.clone());
                        }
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
            )
            .child(
                row()
                    .w_full()
                    .gap(8.0)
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
                    .child(
                        danger_button(t, "wt-finish-btn", "Finish", Some(&icons::CHECK))
                            .grow(1.0)
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.stop_walkthrough(finish_id.clone());
                                } else {
                                    s.walkthrough_recording = false;
                                    crate::windows::walkthrough_column::close(s);
                                    crate::windows::ink::close(s);
                                }
                            }),
                    ),
            );
    }
    c
}

fn capture_settings_card(s: &AppState, t: &Theme) -> El {
    let ui = &s.walkthrough_ui;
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
                .focusable(true)
                .grow(1.0)
                .h(26.0)
                .center()
                .radius(7.0)
                .fill(if on { t.tint } else { t.field })
                .border(1.0, if on { t.accent.alpha(0.6) } else { t.border })
                .on_press(move |s: &mut AppState| {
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

    let mut snap_row = row().w_full().gap(6.0);
    for (val, lbl) in [
        ("region", "Region"),
        ("window", "Window"),
        ("screen", "Screen"),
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
                        .font(font(11.5, if on { 620.0 } else { 480.0 }))
                        .color(if on { t.accent_soft } else { t.muted }),
                ),
        );
    }

    let mut writer_row = row().w_full().gap(5.0);
    for (val, lbl) in [
        ("claude_code", "Claude"),
        ("codex", "Codex"),
        ("opencode_cli", "OpenCode"),
    ] {
        let on = ui.writer_agent == val;
        writer_row = writer_row.child(
            row()
                .key(format!("wt-writer-{val}"))
                .role("radio")
                .label(lbl)
                .checked(on)
                .focusable(true)
                .grow(1.0)
                .h(26.0)
                .center()
                .radius(7.0)
                .fill(if on { t.purple_wash } else { t.field })
                .border(1.0, if on { t.purple.alpha(0.6) } else { t.border })
                .on_press(move |s: &mut AppState| {
                    s.walkthrough_ui.writer_agent = val.to_string();
                    persist_walkthrough_prefs(s);
                })
                .child(
                    text(lbl)
                        .font(font(11.0, if on { 620.0 } else { 480.0 }))
                        .color(if on { t.purple_text } else { t.muted }),
                ),
        );
    }

    let mut c = card(t)
        .gap(10.0)
        .child(section_label(t, "CAPTURE & WRITE-UP"))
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
                            text("Turn narration + steps into clean guide")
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
        .child(
            pill_button(
                t,
                "wt-toggle-prompt",
                if ui.prompt_editor_open {
                    "Hide Custom Instructions"
                } else {
                    "Edit Write-up Instructions"
                },
                Some(&icons::EDIT),
                ui.prompt_editor_open,
            )
            .w_full()
            .on_press(|s: &mut AppState| {
                s.walkthrough_ui.prompt_editor_open = !s.walkthrough_ui.prompt_editor_open;
            }),
        );

    if ui.prompt_editor_open {
        c = c
            .child(
                el().w_full()
                    .h(84.0)
                    .padding(8.0)
                    .radius(8.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(
                        text_input(&ui.writeup_prompt, font(12.0, 420.0).lh(17.0))
                            .key("wt-prompt-editor")
                            .label("Custom write-up instructions")
                            .w_full()
                            .color(t.text)
                            .placeholder("Custom write-up style instructions…", t.faint)
                            .on_edit(|s: &mut AppState| &mut s.walkthrough_ui.writeup_prompt),
                    ),
            )
            .child(
                pill_button(
                    t,
                    "wt-prompt-save",
                    "Save Instructions",
                    Some(&icons::SAVE),
                    true,
                )
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    persist_walkthrough_prefs(s);
                    s.walkthrough_ui.prompt_editor_open = false;
                    s.toast("Saved write-up instructions", ToastTone::Success, tx);
                }),
            );
    }

    c
}

fn library_card(s: &AppState, t: &Theme) -> El {
    let mut c = card(t).gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "SAVED WALKTHROUGHS"))
            .child(badge(format!("{}", s.walkthroughs.len()), t.muted, t.field)),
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
        for item in &s.walkthroughs {
            c = c.child(library_row(s, t, item));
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
            .pixels_fit(px, SurfaceFit::Fill)
            .border(1.0, t.border)
    } else {
        el().size(52.0, 36.0)
            .radius(6.0)
            .center()
            .fill(t.surface)
            .border(1.0, t.border)
            .child(icon(&icons::CAMERA, 14.0).color(t.faint))
    };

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
                b.load_walkthrough_detail(id.clone());
            }
        })
        .child(thumb)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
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
                .child(
                    text(format!(
                        "{} · {}",
                        short_timestamp(&item.created_at),
                        fmt_clock(item.duration_sec)
                    ))
                    .font(font(11.0, 400.0))
                    .color(t.faint),
                ),
        )
}

fn storyboard_pane(s: &AppState, t: &Theme) -> El {
    let detail_opt: Option<&UiWalkthroughDetail> = s
        .active_walkthrough
        .as_ref()
        .or(s.selected_walkthrough.as_ref());

    let Some(detail) = detail_opt else {
        return panel(t).center().child(empty_state(
            t,
            &icons::CAMERA,
            "No walkthrough selected",
            "Start a Walkthrough to narrate steps while snapping annotated screenshots, then publish clean docs.",
        ));
    };

    let id = detail.id.clone();
    let version = detail.active_writeup_version.unwrap_or(1);
    let writeup_id = id.clone();
    let exp_md_id = id.clone();
    let exp_pdf_id = id.clone();
    let exp_docx_id = id.clone();
    let del_id = id.clone();
    let copy_key = format!("wt-copy-{id}");
    let copied = s.copied_key.as_ref().is_some_and(|(k, _)| k == &copy_key);
    let md_copy = detail.writeup_markdown.clone();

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
        title_row = title_row.child(badge(ref_code.clone(), t.accent_soft, t.tint));
    }

    let mut header = col()
        .w_full()
        .px(20.0)
        .py(16.0)
        .gap(10.0)
        .child(
            col().w_full().gap(4.0).child(title_row).child(
                text(format!(
                    "{} steps · {} · {}",
                    detail.shots.len(),
                    fmt_clock(detail.duration_sec),
                    detail.status
                ))
                .font(font(12.0, 420.0))
                .color(t.muted),
            ),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .child(
                    pill_button(
                        t,
                        "wt-gen-writeup",
                        if s.walkthrough_writing {
                            "Writing…"
                        } else {
                            "AI Write-up"
                        },
                        Some(&icons::WAND_SPARKLES),
                        true,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            s.walkthrough_writing = true;
                            b.generate_walkthrough_writeup(writeup_id.clone(), "default".into());
                        }
                    }),
                )
                .child(
                    pill_button(
                        t,
                        "wt-send-btn",
                        "Send to Agent",
                        Some(&icons::SEND),
                        s.walkthrough_ui.send_menu_open,
                    )
                    .on_press(|s: &mut AppState| {
                        s.walkthrough_ui.send_menu_open = !s.walkthrough_ui.send_menu_open;
                        if s.walkthrough_ui.send_menu_open
                            && let Some(b) = s.backend.clone()
                        {
                            b.load_walkthrough_send_options();
                        }
                    }),
                )
                .child(
                    pill_button(t, "wt-exp-md", "MD", Some(&icons::DOWNLOAD), false).on_press(
                        move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.export_walkthrough(exp_md_id.clone(), "markdown".into());
                            }
                        },
                    ),
                )
                .child(
                    pill_button(t, "wt-exp-pdf", "PDF", Some(&icons::FILE_TEXT), false).on_press(
                        move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.export_walkthrough(exp_pdf_id.clone(), "pdf".into());
                            }
                        },
                    ),
                )
                .child(pill_button(t, "wt-exp-docx", "DOCX", None, false).on_press(
                    move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.export_walkthrough(exp_docx_id.clone(), "docx".into());
                        }
                    },
                ))
                .child(el().grow(1.0))
                .child(
                    danger_button(t, "wt-del", "Delete", Some(&icons::TRASH)).on_press(
                        move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.delete_walkthrough(del_id.clone());
                            } else {
                                s.selected_walkthrough = None;
                            }
                        },
                    ),
                ),
        );

    if s.walkthrough_ui.send_menu_open {
        let agents: Vec<String> = s
            .walkthrough_ui
            .send_options
            .as_ref()
            .map(|o| o.agents.clone())
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| vec!["claude_code".into(), "codex".into(), "opencode".into()]);
        let mut agent_row = row().w_full().gap(6.0).center_y();
        for ag in agents {
            let sid = id.clone();
            let target = ag.clone();
            let lbl = match ag.as_str() {
                "claude_code" => "Claude Code".to_string(),
                "codex" => "Codex".to_string(),
                "opencode" | "opencode_cli" => "OpenCode".to_string(),
                other => other.to_string(),
            };
            agent_row = agent_row.child(
                pill_button(
                    t,
                    format!("wt-send-ag-{ag}"),
                    lbl.clone(),
                    Some(&icons::TERMINAL),
                    false,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if let Some(b) = s.backend.clone() {
                        b.send_walkthrough_to_agent(
                            sid.clone(),
                            version,
                            WalkthroughSendDestination {
                                target: target.clone(),
                                folder: s.walkthrough_ui.send_folder_input.text.clone(),
                                thread_id: String::new(),
                                thread_title: String::new(),
                                remember: true,
                            },
                        );
                    } else {
                        s.walkthrough_ui.send_menu_open = false;
                        s.toast(format!("Sent walkthrough to {lbl}"), ToastTone::Success, tx);
                    }
                }),
            );
        }
        header = header.child(
            col()
                .w_full()
                .padding(10.0)
                .gap(8.0)
                .radius(10.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(single_line_input(
                    t,
                    "wt-send-folder",
                    "Target project folder path (optional)…",
                    &s.walkthrough_ui.send_folder_input,
                    |s| &mut s.walkthrough_ui.send_folder_input,
                ))
                .child(agent_row),
        );
    }

    let mut body = col().w_full().padding(20.0).gap(14.0);

    if !detail.writeup_markdown.trim().is_empty() {
        body = body.child(
            card(t)
                .gap(10.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .child(section_label(t, "GENERATED WRITE-UP"))
                        .child(
                            pill_button(
                                t,
                                "wt-copy-md",
                                if copied { "Copied" } else { "Copy Markdown" },
                                Some(if copied { &icons::CHECK } else { &icons::COPY }),
                                false,
                            )
                            .on_press(
                                move |s: &mut AppState, tx: &mut Tx| {
                                    s.copy_text(copy_key.clone(), md_copy.clone(), tx);
                                },
                            ),
                        ),
                )
                .child(
                    text(detail.writeup_markdown.clone())
                        .font(font(13.5, 430.0).lh(21.0))
                        .color(t.body)
                        .wrap()
                        .w_full()
                        .selectable(true),
                ),
        );
    }

    body = body.child(section_label(t, "CAPTURED STEPS & SCREENSHOTS"));
    if detail.shots.is_empty() {
        body = body.child(empty_state(
            t,
            &icons::CAMERA,
            "No screenshots captured yet",
            "Click Snap Screenshot Step while narrating to build your storyboard.",
        ));
    } else {
        for (idx, shot) in detail.shots.iter().enumerate() {
            let wt_id_up = detail.id.clone();
            let wt_id_down = detail.id.clone();
            let wt_id_rm = detail.id.clone();
            let wt_id_edit = detail.id.clone();
            let sid_up = shot.id.clone();
            let sid_down = shot.id.clone();
            let sid_rm = shot.id.clone();
            let sid_edit = shot.id.clone();
            let sid_thumb_edit = shot.id.clone();
            let wt_id_thumb_edit = detail.id.clone();
            let accent = parse_hex_color(&shot.aspect_color, t.accent_soft);

            let thumb_block = if let Some(px) = s.media.pixels(&shot.id) {
                el().key(format!("shot-thumb-{}", shot.id))
                    .role("button")
                    .label("Annotate screenshot")
                    .focusable(true)
                    .w(210.0)
                    .h(126.0)
                    .radius(10.0)
                    .pixels_fit(px, SurfaceFit::Fill)
                    .border(1.0, t.border)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        let frame = s
                            .media
                            .get(&sid_thumb_edit)
                            .cloned()
                            .unwrap_or_else(|| make_demo_screenshot(idx as u8, 960, 600));
                        s.snap_session = Some(SnapSessionState::new(
                            SnapDestination::WalkthroughShot {
                                walkthrough_id: wt_id_thumb_edit.clone(),
                                shot_id: Some(sid_thumb_edit.clone()),
                            },
                            frame,
                            true,
                        ));
                        crate::windows::snap::open(s, tx);
                    })
            } else {
                el().w(210.0)
                    .h(126.0)
                    .radius(10.0)
                    .center()
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(icon(&icons::CAMERA, 22.0).color(t.faint))
            };

            let step_text_col = col()
                .grow(1.0)
                .min_w(0.0)
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(badge(
                                    format!("Step {}", shot.step_number),
                                    Color::WHITE,
                                    accent,
                                ))
                                .child(
                                    text(if shot.title.is_empty() {
                                        "Captured Step".to_string()
                                    } else {
                                        shot.title.clone()
                                    })
                                    .font(font(14.0, 620.0))
                                    .color(t.text),
                                )
                                .child(if shot.window_title.is_empty() {
                                    el()
                                } else {
                                    badge(shot.window_title.clone(), t.muted, t.field)
                                }),
                        )
                        .child(
                            row()
                                .gap(4.0)
                                .child(
                                    icon_button(
                                        t,
                                        format!("shot-edit-{}", shot.id),
                                        "Annotate screenshot",
                                        &icons::EDIT,
                                        t.accent_soft,
                                        26.0,
                                    )
                                    .on_press(
                                        move |s: &mut AppState, tx: &mut Tx| {
                                            let frame =
                                                s.media.get(&sid_edit).cloned().unwrap_or_else(
                                                    || make_demo_screenshot(idx as u8, 960, 600),
                                                );
                                            s.snap_session = Some(SnapSessionState::new(
                                                SnapDestination::WalkthroughShot {
                                                    walkthrough_id: wt_id_edit.clone(),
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
                                        format!("shot-up-{}", shot.id),
                                        "Move step up",
                                        &icons::ARROW_UP,
                                        t.muted,
                                        26.0,
                                    )
                                    .on_press(
                                        move |s: &mut AppState| {
                                            if let Some(b) = s.backend.clone() {
                                                b.edit_walkthrough_board(
                                                    wt_id_up.clone(),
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
                                        format!("shot-dn-{}", shot.id),
                                        "Move step down",
                                        &icons::ARROW_DOWN,
                                        t.muted,
                                        26.0,
                                    )
                                    .on_press(
                                        move |s: &mut AppState| {
                                            if let Some(b) = s.backend.clone() {
                                                b.edit_walkthrough_board(
                                                    wt_id_down.clone(),
                                                    LiveBoardEdit::Down {
                                                        shot_id: sid_down.clone(),
                                                    },
                                                );
                                            }
                                        },
                                    ),
                                )
                                .child(
                                    icon_button(
                                        t,
                                        format!("shot-rm-{}", shot.id),
                                        "Remove step",
                                        &icons::TRASH,
                                        t.red_text,
                                        26.0,
                                    )
                                    .on_press(
                                        move |s: &mut AppState| {
                                            if let Some(b) = s.backend.clone() {
                                                b.edit_walkthrough_board(
                                                    wt_id_rm.clone(),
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
                .child(
                    text(if shot.narration.is_empty() {
                        "(No spoken narration attached to this step)".to_string()
                    } else {
                        shot.narration.clone()
                    })
                    .font(font(13.5, 430.0).lh(20.0))
                    .color(t.body)
                    .wrap()
                    .w_full(),
                )
                .child(if shot.annotation_summary.is_empty() {
                    el()
                } else {
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(icon(&icons::EDIT, 12.0).color(t.accent_soft))
                        .child(
                            text(format!("Markup: {}", shot.annotation_summary))
                                .font(font(11.5, 500.0))
                                .color(t.muted),
                        )
                });

            body = body.child(
                card(t).key(format!("wt-shot-{}", shot.id)).child(
                    row()
                        .w_full()
                        .gap(14.0)
                        .child(thumb_block)
                        .child(step_text_col),
                ),
            );
        }
    }

    panel(t)
        .key("wt-storyboard-panel")
        .child(header)
        .child(divider(t))
        .child(
            col()
                .key("wt-storyboard-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(body),
        )
}
