//! Walkthrough Capture & Storyboard screen wired directly to `AppController`:
//! live narrated screen-capture sessions, instant Snap Step, Pause/Finish, shot reordering/undo,
//! AI Write-up generation, Walkthrough Library, and Markdown/DOCX/PDF export.

use crate::icons;
use crate::state::AppState;
use crate::theme::{Theme, font, parse_hex_color};
use crate::widgets::{
    badge, card, danger_button, divider, empty_state, fmt_clock, heading, icon_button, panel,
    pill_button, section_label, short_timestamp, single_line_input,
};
use ow_walkthrough::desktop::{LiveBoardEdit, UiWalkthroughDetail, UiWalkthroughSummary};
use rune::{Color, El, ScrollSpec, Tx, col, icon, row, text};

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
                    .w(324.0)
                    .h_full()
                    .scroll(ScrollSpec::default())
                    .child(left_column(s, t).w(324.0)),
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
        .child(library_card(s, t))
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
                badge("Narrated Steps", t.accent_soft, t.tint)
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
                        if let Some(b) = s.backend.clone() {
                            b.start_walkthrough(title);
                        } else {
                            s.walkthrough_recording = true;
                            s.toast(
                                "Started sample walkthrough",
                                crate::state::ToastTone::Info,
                                tx,
                            );
                        }
                    })
                    .child(icon(&icons::CAMERA, 18.0).color(Color::WHITE))
                    .child(
                        text("Start Walkthrough")
                            .font(font(14.5, 650.0))
                            .color(Color::WHITE),
                    ),
            );
    } else {
        let snap_id = active_id.clone();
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
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.snap_walkthrough(snap_id.clone());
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
                                }
                            }),
                    ),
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

    col()
        .key(format!("wt-lib-{id}"))
        .role("button")
        .label(format!("Open walkthrough {}", item.title))
        .focusable(true)
        .w_full()
        .padding(10.0)
        .gap(4.0)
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
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    text(if item.title.trim().is_empty() {
                        "Untitled Walkthrough".to_string()
                    } else {
                        item.title.clone()
                    })
                    .font(font(13.0, 600.0))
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
            .font(font(11.5, 400.0))
            .color(t.faint),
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
    let writeup_id = id.clone();
    let exp_md_id = id.clone();
    let exp_pdf_id = id.clone();
    let exp_docx_id = id.clone();
    let del_id = id.clone();
    let copy_key = format!("wt-copy-{id}");
    let copied = s.copied_key.as_ref().is_some_and(|(k, _)| k == &copy_key);
    let md_copy = detail.writeup_markdown.clone();

    let header = col()
        .w_full()
        .px(20.0)
        .py(16.0)
        .gap(10.0)
        .child(
            col()
                .w_full()
                .gap(4.0)
                .child(
                    heading(
                        t,
                        if detail.title.is_empty() {
                            "Walkthrough"
                        } else {
                            &detail.title
                        },
                    )
                    .truncate()
                    .w_full(),
                )
                .child(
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
                .child(rune::el().grow(1.0))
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

    body = body.child(section_label(t, "CAPTURED STEPS"));
    if detail.shots.is_empty() {
        body = body.child(empty_state(
            t,
            &icons::CAMERA,
            "No screenshots captured yet",
            "Click Snap Screenshot Step while narrating to build your storyboard.",
        ));
    } else {
        for shot in &detail.shots {
            let wt_id_up = detail.id.clone();
            let wt_id_down = detail.id.clone();
            let wt_id_rm = detail.id.clone();
            let sid_up = shot.id.clone();
            let sid_down = shot.id.clone();
            let sid_rm = shot.id.clone();
            let accent = parse_hex_color(&shot.aspect_color, t.accent_soft);

            body = body.child(
                card(t)
                    .key(format!("wt-shot-{}", shot.id))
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
                                        rune::el()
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
                                            format!("shot-up-{}", shot.id),
                                            "Move step up",
                                            &icons::CHEVRON_LEFT,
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
                                            &icons::CHEVRON_RIGHT,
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
                        rune::el()
                    } else {
                        text(format!("Markup: {}", shot.annotation_summary))
                            .font(font(11.5, 500.0))
                            .color(t.muted)
                    }),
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
