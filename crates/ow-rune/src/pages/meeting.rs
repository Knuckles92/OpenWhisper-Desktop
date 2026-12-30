//! Meeting Mode screen wired directly to `AppController`: live meeting recording controls,
//! live Web Dashboard link, Past Meetings archive, speaker-colored transcript reader,
//! interactive waveform playback scrubber, notes/summary/insights tabs, AI meeting Q&A,
//! and Markdown/DOCX/PDF export.

use crate::app_models::{SnapDestination, SnapSessionState};
use crate::icons;
use crate::media::make_demo_screenshot;
use crate::state::{AppState, MeetingReaderTab, ToastTone};
use crate::theme::{Theme, font, parse_hex_color, speaker_tone};
use crate::widgets::{
    badge, card, danger_button, divider, empty_state, fmt_clock, heading, panel, pill_button,
    section_label, short_timestamp, single_line_input,
};
use ow_app::controller::{UiMeetingDetail, UiMeetingSummary};
use rune::{
    Color, Drag, El, Phase as Touch, ScrollSpec, Shape, SurfaceFit, TextEdit, Tx, canvas_with_live,
    col, el, icon, row, text, text_input,
};
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[must_use]
pub fn view(s: &AppState, t: &Theme, wide: bool, _content_w: f32) -> El {
    let reader = reader_pane(s, t);
    if wide {
        row()
            .key("meeting-wide")
            .w_full()
            .h_full()
            .px(22.0)
            .pt(16.0)
            .pb(18.0)
            .gap(16.0)
            .child(
                col()
                    .key("meeting-left-scroll")
                    .w(324.0)
                    .h_full()
                    .scroll(ScrollSpec::default())
                    .child(left_column(s, t).w(324.0)),
            )
            .child(reader.grow(1.0).min_w(0.0).h_full())
    } else {
        col()
            .key("meeting-narrow-scroll")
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
                    .child(reader.w_full().min_h(480.0))
                    .child(archive_card(s, t)),
            )
    }
}

fn left_column(s: &AppState, t: &Theme) -> El {
    col()
        .gap(14.0)
        .pb(18.0)
        .child(controls_card(s, t))
        .child(archive_card(s, t))
}

fn controls_card(s: &AppState, t: &Theme) -> El {
    let live = s.meeting_recording;
    let paused = s.meeting_paused;
    let busy = s.meeting_busy;

    let mut c = card(t).gap(12.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(text("Meeting Mode").font(font(16.5, 650.0)).color(t.text))
            .child(if live {
                badge(
                    if paused { "Paused" } else { "LIVE" },
                    if paused { t.amber_text } else { t.red_text },
                    if paused { t.amber_wash } else { t.red_wash },
                )
            } else {
                badge("Dual Audio", t.green_text, t.green_wash)
            }),
    );

    if !live {
        c = c
            .child(single_line_input(
                t,
                "meeting-title-input",
                "Optional meeting title…",
                &s.meeting_title_input,
                |s| &mut s.meeting_title_input,
            ))
            .child(
                row()
                    .key("meeting-start-btn")
                    .role("button")
                    .label("Start Meeting")
                    .focusable(true)
                    .w_full()
                    .h(48.0)
                    .gap(9.0)
                    .center()
                    .radius(12.0)
                    .continuous_corners()
                    .fill(if busy { t.green.alpha(0.6) } else { t.green })
                    .hover_brightness(1.06)
                    .press_scale(0.98)
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        let title = s.meeting_title_input.text.trim().to_string();
                        let with_insights = s.settings.meeting_insights_enabled;
                        if let Some(b) = s.backend.clone() {
                            s.meeting_busy = true;
                            b.start_meeting(title, with_insights);
                        } else {
                            s.meeting_recording = true;
                            s.toast("Started sample meeting", crate::state::ToastTone::Info, tx);
                        }
                    })
                    .child(icon(&icons::USERS, 18.0).color(Color::WHITE))
                    .child(
                        text(if busy { "Starting…" } else { "Start Meeting" })
                            .font(font(14.5, 650.0))
                            .color(Color::WHITE),
                    ),
            );
    } else {
        let active_id = s
            .active_meeting_id
            .clone()
            .or_else(|| s.selected_meeting.as_ref().map(|m| m.id.clone()))
            .unwrap_or_default();
        let pause_id = active_id.clone();
        let stop_id = active_id;
        c = c.child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    pill_button(
                        t,
                        "meeting-pause-btn",
                        if paused { "Resume" } else { "Pause" },
                        Some(if paused { &icons::PLAY } else { &icons::PAUSE }),
                        false,
                    )
                    .grow(1.0)
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.pause_or_resume_meeting(pause_id.clone(), !paused);
                        } else {
                            s.meeting_paused = !paused;
                        }
                    }),
                )
                .child(
                    danger_button(t, "meeting-stop-btn", "End Meeting", Some(&icons::SQUARE))
                        .grow(1.0)
                        .on_press(move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                s.meeting_busy = true;
                                b.stop_meeting(stop_id.clone());
                            } else {
                                s.meeting_recording = false;
                            }
                        }),
                ),
        );
    }

    let dash_id = s
        .active_meeting_id
        .clone()
        .or_else(|| s.selected_meeting.as_ref().map(|m| m.id.clone()))
        .unwrap_or_else(|| "live".into());

    c.child(
        pill_button(
            t,
            "meeting-open-dash",
            "Open Live Web Dashboard",
            Some(&icons::EXTERNAL_LINK),
            false,
        )
        .w_full()
        .on_press(move |s: &mut AppState| {
            if let Some(b) = s.backend.clone() {
                b.open_meeting_dashboard(dash_id.clone());
            }
        }),
    )
}

fn archive_card(s: &AppState, t: &Theme) -> El {
    let mut c = card(t).gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "PAST MEETINGS"))
            .child(badge(format!("{}", s.meetings.len()), t.muted, t.field)),
    );

    if s.meetings.is_empty() {
        c = c.child(
            text("Completed meetings appear here with transcripts, speakers, and AI notes.")
                .font(font(12.0, 400.0).lh(17.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        );
    } else {
        for m in &s.meetings {
            c = c.child(meeting_list_row(s, t, m));
        }
    }
    c
}

fn meeting_list_row(s: &AppState, t: &Theme, m: &UiMeetingSummary) -> El {
    let id = m.id.clone();
    let selected = s.selected_meeting.as_ref().is_some_and(|d| d.id == m.id);

    col()
        .key(format!("meeting-row-{id}"))
        .role("button")
        .label(format!("Open meeting {}", m.title))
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
                b.load_meeting_detail(id.clone());
            }
        })
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .gap(6.0)
                .child(
                    text(if m.title.trim().is_empty() {
                        "Untitled Meeting".to_string()
                    } else {
                        m.title.clone()
                    })
                    .font(font(13.0, 600.0))
                    .color(t.text)
                    .truncate()
                    .grow(1.0),
                )
                .child(
                    text(fmt_clock(m.duration_sec.max(0) as u64))
                        .font(font(11.0, 500.0))
                        .color(t.muted),
                ),
        )
        .child(
            text(format!(
                "{} · {} speakers · {} words",
                short_timestamp(&m.started_at),
                m.speaker_count,
                m.word_count
            ))
            .font(font(11.5, 400.0))
            .color(t.faint),
        )
}

fn reader_pane(s: &AppState, t: &Theme) -> El {
    let Some(detail) = &s.selected_meeting else {
        return panel(t).center().child(empty_state(
            t,
            &icons::USERS,
            "Select or start a meeting",
            "Start Meeting captures microphone + system audio locally with live diarization, AI notes, and Q&A.",
        ));
    };

    let id = detail.id.clone();
    let export_md_id = id.clone();
    let export_pdf_id = id.clone();
    let del_id = id.clone();

    let snap_mtg_id = id.clone();

    let header =
        row()
            .w_full()
            .px(20.0)
            .py(16.0)
            .center_y()
            .justify_between()
            .gap(12.0)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(4.0)
                    .child(
                        heading(
                            t,
                            if detail.title.is_empty() {
                                "Meeting"
                            } else {
                                &detail.title
                            },
                        )
                        .truncate()
                        .w_full(),
                    )
                    .child(
                        text(format!(
                            "{} · {} · {} speakers · {} words · {}",
                            short_timestamp(&detail.started_at),
                            fmt_clock(detail.duration_sec.max(0) as u64),
                            detail.speaker_count,
                            detail.word_count,
                            detail.engine_label
                        ))
                        .font(font(12.0, 420.0))
                        .color(t.muted),
                    ),
            )
            .child(
                row()
                    .gap(6.0)
                    .child(
                        pill_button(
                            t,
                            "mtg-setup-btn",
                            "Setup",
                            Some(&icons::SLIDERS_HORIZONTAL),
                            false,
                        )
                        .on_press(|s: &mut AppState| s.meeting_extra.setup_open = true),
                    )
                    .child(
                        pill_button(t, "mtg-snap-btn", "Snap", Some(&icons::CAMERA), false)
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                if let Some(b) = s.backend.clone() {
                                    b.capture_snap_frame(
                                        SnapDestination::MeetingScreenshot {
                                            meeting_id: snap_mtg_id.clone(),
                                        },
                                        false,
                                    );
                                } else {
                                    s.snap_session = Some(SnapSessionState::new(
                                        SnapDestination::MeetingScreenshot {
                                            meeting_id: snap_mtg_id.clone(),
                                        },
                                        make_demo_screenshot(2, 1280, 800),
                                        false,
                                    ));
                                    crate::windows::snap::open(s, tx);
                                }
                            }),
                    )
                    .child(
                        pill_button(t, "mtg-exp-md", "MD", Some(&icons::DOWNLOAD), false).on_press(
                            move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.export_meeting(export_md_id.clone(), "markdown".into());
                                }
                            },
                        ),
                    )
                    .child(
                        pill_button(t, "mtg-exp-pdf", "PDF", Some(&icons::FILE_TEXT), false)
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.export_meeting(export_pdf_id.clone(), "pdf".into());
                                }
                            }),
                    )
                    .child(
                        danger_button(t, "mtg-del", "Delete", Some(&icons::TRASH)).on_press(
                            move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.delete_meeting(del_id.clone());
                                } else {
                                    s.selected_meeting = None;
                                }
                            },
                        ),
                    ),
            );

    let scrubber = meeting_waveform_bar(s, t, detail);

    let tab_btn = |tab: MeetingReaderTab, label: &'static str| {
        let on = s.meeting_tab == tab;
        pill_button(t, format!("mtg-tab-{label}"), label, None, on)
            .on_press(move |s: &mut AppState| s.meeting_tab = tab)
    };
    let tabs = row()
        .w_full()
        .px(20.0)
        .py(10.0)
        .gap(8.0)
        .child(tab_btn(MeetingReaderTab::Transcript, "Transcript"))
        .child(tab_btn(MeetingReaderTab::Notes, "Notes"))
        .child(tab_btn(MeetingReaderTab::Insights, "Insights & Q&A"))
        .child(tab_btn(MeetingReaderTab::Summary, "Summary"));

    let body = match s.meeting_tab {
        MeetingReaderTab::Transcript => {
            let mut tr = transcript_body(t, detail);
            if !s.meeting_extra.screenshots.is_empty() {
                let mut strip = row().w_full().gap(10.0);
                for (sid, caption) in &s.meeting_extra.screenshots {
                    let thumb = if let Some(px) = s.media.pixels(sid) {
                        el().size(140.0, 86.0)
                            .radius(8.0)
                            .pixels_fit(px, SurfaceFit::Fill)
                            .border(1.0, t.border)
                    } else {
                        el().size(140.0, 86.0)
                            .radius(8.0)
                            .center()
                            .fill(t.field)
                            .child(icon(&icons::CAMERA, 16.0).color(t.faint))
                    };
                    strip = strip.child(
                        col()
                            .key(format!("mtg-sc-{sid}"))
                            .w(156.0)
                            .padding(8.0)
                            .gap(6.0)
                            .radius(10.0)
                            .fill(t.surface)
                            .border(1.0, t.border)
                            .child(thumb)
                            .child(
                                text(caption.clone())
                                    .font(font(11.0, 440.0))
                                    .color(t.muted)
                                    .truncate()
                                    .w_full(),
                            ),
                    );
                }
                tr = tr.child(
                    col()
                        .w_full()
                        .pt(8.0)
                        .gap(8.0)
                        .child(section_label(t, "MEETING SCREENSHOTS"))
                        .child(strip),
                );
            }
            tr
        }
        MeetingReaderTab::Notes => notes_editor_body(s, t, detail),
        MeetingReaderTab::Summary => markdown_body(
            t,
            "Executive Summary",
            if detail.summary_markdown.trim().is_empty() {
                "No summary generated yet for this meeting."
            } else {
                &detail.summary_markdown
            },
        ),
        MeetingReaderTab::Insights => insights_and_qa_body(s, t, detail),
    };

    panel(t)
        .key("meeting-reader-panel")
        .child(header)
        .child(divider(t))
        .child(scrubber)
        .child(divider(t))
        .child(tabs)
        .child(divider(t))
        .child(
            col()
                .key("meeting-reader-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(body),
        )
}

fn meeting_waveform_bar(s: &AppState, t: &Theme, detail: &UiMeetingDetail) -> El {
    let head = Arc::clone(&s.meeting_play_head);
    let accent = t.accent;
    let bar_off = t.border_strong;
    let duration_ms = (detail.duration_sec.max(1) as u64) * 1000;
    let audio_path = detail.audio_path.clone();
    let playing = s.playback.playing
        && audio_path
            .as_deref()
            .is_some_and(|p| s.playback.path.as_deref() == Some(p));

    row()
        .w_full()
        .px(20.0)
        .py(10.0)
        .gap(12.0)
        .center_y()
        .child(
            pill_button(
                t,
                "mtg-play",
                if playing { "Pause" } else { "Play" },
                Some(if playing { &icons::PAUSE } else { &icons::PLAY }),
                true,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if let Some(path) = &audio_path
                    && let Some(b) = s.backend.clone()
                {
                    if playing {
                        b.toggle_pause_audio();
                    } else {
                        b.play_audio_file(path.clone());
                    }
                } else {
                    s.toast(
                        "No saved audio file for this meeting",
                        crate::state::ToastTone::Info,
                        tx,
                    );
                }
            }),
        )
        .child(
            el().key("mtg-timeline")
                .role("slider")
                .label("Meeting playback timeline")
                .grow(1.0)
                .min_w(0.0)
                .h(40.0)
                .cursor(rune::Cursor::Pointer)
                .on_drag(move |s: &mut AppState, d: &mut Drag, _tx: &mut Tx| {
                    if d.phase != Touch::Up && d.w > 1.0 {
                        let frac = (d.x / d.w).clamp(0.0, 1.0);
                        s.meeting_play_head.store(frac.to_bits(), Ordering::Relaxed);
                        s.meeting_head_rev.bump();
                        if let Some(b) = s.backend.clone() {
                            b.seek_audio((frac as f64 * duration_ms as f64) as u64);
                        }
                    }
                })
                .child(
                    canvas_with_live(&s.meeting_head_rev, move |[w, h], _, mut shape: Shape| {
                        let at = f32::from_bits(head.load(Ordering::Relaxed)).clamp(0.0, 1.0);
                        let bars = ((w / 4.0) as usize).clamp(24, 160);
                        let pitch = w / bars as f32;
                        for i in 0..bars {
                            let f = i as f32 / bars as f32;
                            let env = 0.25
                                + 0.75
                                    * ((f * 31.0).sin().abs() * 0.6 + (f * 73.0).cos().abs() * 0.4);
                            let bh = (h * 0.8 * env).max(4.0);
                            let color = if f <= at { accent } else { bar_off };
                            shape = shape.rounded_rect(
                                [
                                    i as f32 * pitch,
                                    (h - bh) * 0.5,
                                    (pitch * 0.62).max(1.5),
                                    bh,
                                ],
                                1.5,
                                color,
                            );
                        }
                        let hx = at * w;
                        shape.rounded_rect([hx - 1.0, 2.0, 2.5, h - 4.0], 1.2, accent)
                    })
                    .w_full()
                    .h_full()
                    .a11y_hidden(),
                ),
        )
}

fn transcript_body(t: &Theme, detail: &UiMeetingDetail) -> El {
    if detail.segments.is_empty() {
        return empty_state(
            t,
            &icons::AUDIO_LINES,
            "No transcript lines yet",
            "Spoken dialogue from your microphone and meeting audio will stream in here.",
        );
    }
    let mut list = col().w_full().padding(18.0).gap(10.0);
    for (idx, seg) in detail.segments.iter().enumerate() {
        let tone = parse_hex_color(&seg.speaker_color, speaker_tone(t, idx));
        list = list.child(
            row()
                .key(format!("seg-{}", seg.id))
                .w_full()
                .padding(12.0)
                .gap(12.0)
                .radius(11.0)
                .fill(t.surface)
                .border(1.0, t.border)
                .child(el().w(3.0).h(36.0).radius(2.0).fill(tone))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(
                                    text(seg.speaker.clone())
                                        .font(font(12.5, 620.0))
                                        .color(tone),
                                )
                                .child(
                                    text(fmt_clock(seg.start_sec.max(0.0) as u64))
                                        .font(font(11.5, 450.0))
                                        .color(t.faint),
                                )
                                .child(if seg.channel_label.is_empty() {
                                    el()
                                } else {
                                    badge(seg.channel_label.clone(), t.muted, t.field)
                                }),
                        )
                        .child(
                            text(seg.text.clone())
                                .font(font(14.0, 430.0).lh(21.0))
                                .color(t.text)
                                .wrap()
                                .w_full()
                                .selectable(true),
                        ),
                ),
        );
    }
    list
}

fn notes_editor_body(s: &AppState, t: &Theme, detail: &UiMeetingDetail) -> El {
    let mid = detail.id.clone();
    let existing = detail.notes_markdown.clone();
    if s.meeting_extra.notes_editing {
        col()
            .w_full()
            .padding(22.0)
            .gap(12.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(
                        text("Edit Meeting Notes")
                            .font(font(15.5, 650.0))
                            .color(t.text),
                    )
                    .child(
                        row()
                            .gap(6.0)
                            .child(
                                pill_button(t, "mtg-notes-cancel", "Cancel", None, false).on_press(
                                    |s: &mut AppState| {
                                        s.meeting_extra.notes_editing = false;
                                    },
                                ),
                            )
                            .child(
                                pill_button(
                                    t,
                                    "mtg-notes-save",
                                    "Save Notes",
                                    Some(&icons::SAVE),
                                    true,
                                )
                                .on_press(
                                    move |s: &mut AppState, tx: &mut Tx| {
                                        let text_val = s.meeting_extra.notes_draft.text.clone();
                                        if let Some(b) = s.backend.clone() {
                                            b.update_meeting_notes(mid.clone(), text_val);
                                        } else {
                                            if let Some(m) = &mut s.selected_meeting {
                                                m.notes_markdown = text_val;
                                            }
                                            s.meeting_extra.notes_editing = false;
                                            s.toast("Meeting notes saved", ToastTone::Success, tx);
                                        }
                                    },
                                ),
                            ),
                    ),
            )
            .child(
                el().w_full()
                    .h(240.0)
                    .padding(14.0)
                    .radius(12.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(
                        text_input(&s.meeting_extra.notes_draft, font(14.0, 430.0).lh(21.0))
                            .key("mtg-notes-editor")
                            .label("Meeting notes markdown")
                            .w_full()
                            .color(t.text)
                            .placeholder("Write or refine meeting notes…", t.faint)
                            .on_edit(|s: &mut AppState| &mut s.meeting_extra.notes_draft),
                    ),
            )
    } else {
        col()
            .w_full()
            .padding(22.0)
            .gap(12.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(text("Meeting Notes").font(font(15.5, 650.0)).color(t.text))
                    .child(
                        pill_button(t, "mtg-notes-edit", "Edit Notes", Some(&icons::EDIT), false)
                            .on_press(move |s: &mut AppState| {
                                s.meeting_extra.notes_draft = TextEdit::new(&existing);
                                s.meeting_extra.notes_editing = true;
                            }),
                    ),
            )
            .child(
                el().w_full()
                    .padding(16.0)
                    .radius(12.0)
                    .fill(t.surface)
                    .border(1.0, t.border)
                    .child(
                        text(if detail.notes_markdown.trim().is_empty() {
                            "No AI notes generated yet for this meeting.".to_string()
                        } else {
                            detail.notes_markdown.clone()
                        })
                        .font(font(14.0, 430.0).lh(22.0))
                        .color(t.body)
                        .wrap()
                        .w_full()
                        .selectable(true),
                    ),
            )
    }
}

fn markdown_body(t: &Theme, heading_label: &str, body: &str) -> El {
    col()
        .w_full()
        .padding(22.0)
        .gap(12.0)
        .child(
            text(heading_label.to_string())
                .font(font(15.5, 650.0))
                .color(t.text),
        )
        .child(
            el().w_full()
                .padding(16.0)
                .radius(12.0)
                .fill(t.surface)
                .border(1.0, t.border)
                .child(
                    text(body.to_string())
                        .font(font(14.0, 430.0).lh(22.0))
                        .color(t.body)
                        .wrap()
                        .w_full()
                        .selectable(true),
                ),
        )
}

fn insights_and_qa_body(s: &AppState, t: &Theme, detail: &UiMeetingDetail) -> El {
    let ask_id = detail.id.clone();
    let mut box_col = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(section_label(t, "ASK THIS MEETING"))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "mtg-qa-input",
                        "Ask a question about decisions, blockers, or action items…",
                        &s.meeting_question_input,
                        |s| &mut s.meeting_question_input,
                    )
                    .grow(1.0),
                )
                .child(
                    pill_button(t, "mtg-qa-send", "Ask", Some(&icons::SEND), true).on_press(
                        move |s: &mut AppState| {
                            let q = s.meeting_question_input.text.trim().to_string();
                            if !q.is_empty()
                                && let Some(b) = s.backend.clone()
                            {
                                b.ask_meeting_question(ask_id.clone(), q);
                            }
                        },
                    ),
                ),
        );

    if let Some(ans) = &s.meeting_last_answer {
        box_col = box_col.child(
            el().w_full()
                .padding(14.0)
                .radius(12.0)
                .fill(t.tint)
                .border(1.0, t.accent.alpha(0.45))
                .child(
                    text(ans.clone())
                        .font(font(13.5, 450.0).lh(20.0))
                        .color(t.text)
                        .wrap()
                        .w_full()
                        .selectable(true),
                ),
        );
    }

    box_col = box_col.child(section_label(t, "ACTION ITEMS & INSIGHTS"));
    if detail.insights.is_empty() {
        box_col = box_col.child(empty_state(
            t,
            &icons::SPARKLES,
            "No insights extracted yet",
            "Enable AI Meeting Insights in Settings to automatically extract action items and decisions.",
        ));
    } else {
        for ins in &detail.insights {
            box_col = box_col.child(
                row()
                    .key(format!("ins-{}", ins.id))
                    .w_full()
                    .padding(12.0)
                    .gap(10.0)
                    .center_y()
                    .radius(10.0)
                    .fill(t.surface)
                    .border(1.0, t.border)
                    .child(badge(ins.kind.to_uppercase(), t.accent_soft, t.tint))
                    .child(
                        text(ins.text.clone())
                            .font(font(13.5, 460.0))
                            .color(t.text)
                            .wrap()
                            .grow(1.0),
                    )
                    .child(if let Some(owner) = &ins.owner {
                        badge(owner.clone(), t.muted, t.field)
                    } else {
                        el()
                    }),
            );
        }
    }

    box_col
}
