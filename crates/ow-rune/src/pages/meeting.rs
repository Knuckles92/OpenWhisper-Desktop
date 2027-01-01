//! Meeting Mode screen wired directly to `AppController` with full deep parity:
//! Setup Wizard, Live Audio Capture & Dual Meters, Live Captions & Notes,
//! Post-Meeting Finalization Progress & Step Reruns, Custom Reports, MCP Agent Card &
//! Reasoning Effort Levels, Interrupted Meeting Recovery, Screenshots Gallery,
//! Editable Transcript Lines (`MeetingLine`), Full Reader/Annotations Editor,
//! Inline Audio Player Bar + Timestamp Click-to-Seek, Reference Chips, and Multi-Select
//! Past Meetings ZIP Export.

use crate::icons;
use crate::pages::meeting_column::{column_card, controls, footer};
use crate::pages::meeting_live::stage_tab;
use crate::pages::meeting_setup::{
    custom_report_section, finishing_card, processing_status_card, screenshots_strip,
};
use crate::pages::{meeting_live, meeting_reader};
use crate::state::{AppState, ConfirmAction, ConfirmDialogState, MeetingReaderTab, ToastTone};
use crate::state_meeting::{
    FinishingMeetingState, MeetingReaderEditorState, MeetingSetupMode, NoteTakerChoice,
    ReaderEditorMode,
};
use crate::theme::{Theme, font, parse_hex_color, speaker_tone};
use crate::widgets::{
    COLUMN_WIDTH, audio_player_bar, badge, card, divider, empty_state, fmt_clock, fmt_thousands,
    heading, link_button, markdown_view, numbered_steps, overline, panel, pill_button, rule,
    scroll_area, section_label, short_timestamp, single_line_input, single_line_input_submit,
};
use ow_app::controller::{UiMeetingDetail, UiMeetingSummary};
use ow_app::phase8_dtos::MeetingLineEdit;
use rune::{Color, El, ScrollSpec, TextEdit, Tx, col, el, icon, row, text, text_input};

#[must_use]
pub fn view(s: &AppState, t: &Theme, wide: bool, _content_w: f32) -> El {
    let stage = stage_pane(s, t);
    if wide {
        row()
            .key("meeting-wide")
            .w_full()
            .h_full()
            .pl(25.0)
            .pr(49.0)
            .py(16.0)
            .gap(16.0)
            .child(column_card(s, t).w(COLUMN_WIDTH).h_full())
            .child(stage.grow(1.0).min_w(0.0).h_full())
    } else {
        col()
            .key("meeting-narrow-scroll")
            .w_full()
            .h_full()
            .scroll(ScrollSpec::default())
            .child(
                col()
                    .w_full()
                    .pl(16.0)
                    .pr(32.0)
                    .py(16.0)
                    .gap(12.0)
                    .child(card(t).gap(12.0).child(controls(s, t)).child(footer(s, t)))
                    .child(stage.w_full().h(620.0)),
            )
    }
}

pub fn start_meeting(s: &mut AppState, tx: &mut Tx) {
    if !s.settings.meeting_setup_complete && s.backend.is_some() {
        s.mtg_deep.setup.reset_for_open(MeetingSetupMode::Start);
        if let Some(b) = s.backend.clone() {
            b.open_meeting_setup(MeetingSetupMode::Start);
        }
        return;
    }
    let title = s.meeting_title_input.text.trim().to_string();
    let with_insights = s.mtg_deep.note_taker == NoteTakerChoice::BuiltIn;
    let external_notes = Some(s.mtg_deep.note_taker == NoteTakerChoice::OwnAgent);
    let capture_sys = s.mtg_deep.capture_system_audio;
    let brief_raw = s.mtg_deep.meeting_brief_input.text.trim().to_string();
    let brief = (!brief_raw.is_empty()).then_some(brief_raw);

    if let Some(b) = s.backend.clone() {
        s.meeting_busy = true;
        b.start_meeting_capture(
            title,
            with_insights,
            capture_sys,
            external_notes,
            false,
            brief,
            false,
        );
    } else {
        s.meeting_recording = true;
        s.meeting_paused = false;
        s.active_meeting_id = Some("demo-live".to_string());
        s.mtg_deep.live_insights_on = with_insights;
        s.mtg_deep.live_title_input = TextEdit::new(&title);
        s.toast("Started sample meeting", ToastTone::Info, tx);
    }
}

/// Developer mode only: a sample transcript that exercises End, cleanup and reports without audio.
pub fn load_demo_meeting(s: &mut AppState, tx: &mut Tx) {
    let Some(b) = s.backend.clone() else {
        s.meeting_recording = true;
        s.toast("Started sample meeting", ToastTone::Info, tx);
        return;
    };
    s.meeting_busy = true;
    b.start_meeting_capture(
        String::new(),
        s.mtg_deep.note_taker == NoteTakerChoice::BuiltIn,
        false,
        Some(s.mtg_deep.note_taker == NoteTakerChoice::OwnAgent),
        false,
        None,
        true,
    );
}

/// The finished-later state a meeting returns to when it is opened while still processing.
pub fn finishing_from(meeting: &UiMeetingSummary) -> FinishingMeetingState {
    FinishingMeetingState {
        id: meeting.id.clone(),
        title: meeting.title.clone(),
        background_available: meeting.background_available,
        finalization: None,
    }
}

/// Opens a past meeting: its progress, its recovery, or what it recorded.
pub fn open_meeting(s: &mut AppState, meeting: &UiMeetingSummary) {
    let recovering = |r: &ow_app::phase8_dtos::RecoverableMeeting| r.id == meeting.id;
    if meeting.status == "needs_recovery" && s.mtg_deep.recovery.meetings.iter().any(recovering) {
        s.mtg_deep.recovery.modal_open = true;
        return;
    }
    if meeting.status == "processing" {
        s.mtg_deep.background_dismissed.remove(&meeting.id);
        s.mtg_deep.finishing = Some(finishing_from(meeting));
    }
    s.select_meeting(meeting.id.clone());
}

/// How far a past meeting got, as the pill beside it says.
pub fn meeting_status(t: &Theme, m: &UiMeetingSummary) -> (&'static str, Color, Color) {
    let stopped_short = matches!(
        m.finalization_status.as_deref(),
        Some("failed" | "incomplete")
    );
    match m.status.as_str() {
        "processing" => ("Processing", t.amber_text, t.amber_wash),
        "needs_recovery" => ("Recover", t.amber_text, t.amber_wash),
        _ if stopped_short => ("Incomplete", t.amber_text, t.amber_wash),
        _ if m.has_insights => ("Ready", t.accent_soft, t.tint),
        _ => ("Transcript", t.muted, t.field),
    }
}

/// Asks before removing every finished meeting on this computer.
pub fn ask_to_clear(s: &mut AppState) {
    s.confirm_dialog = Some(ConfirmDialogState {
        title: "Clear all past meetings?".into(),
        message: "This permanently removes all completed local meetings, transcripts, and recordings from this computer.".into(),
        confirm_label: "Clear Past Meetings".into(),
        danger: true,
        action: ConfirmAction::ClearPastMeetings,
    });
}

/// The finished meetings recorded on this computer.
pub fn finished_here(s: &AppState) -> impl Iterator<Item = &UiMeetingSummary> {
    s.meetings
        .iter()
        .filter(|m| m.status == "completed" && m.origin_device_id.is_none())
}

pub fn open_archive_export(s: &mut AppState) {
    s.mtg_deep.archive_export.selected_ids = finished_here(s).map(|m| m.id.clone()).collect();
    s.mtg_deep.archive_export.saved_path = None;
    s.mtg_deep.archive_export.error = None;
    s.mtg_deep.archive_export.open = true;
}

fn recent_meeting(t: &Theme, m: &UiMeetingSummary) -> El {
    let title = if m.title.trim().is_empty() {
        "Untitled meeting"
    } else {
        m.title.trim()
    };
    let meta = [
        m.reference.clone().unwrap_or_default(),
        short_timestamp(&m.started_at),
        fmt_clock(m.duration_sec.max(0) as u64),
        format!("{} words", fmt_thousands(m.word_count)),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    let (status, words, fill) = meeting_status(t, m);
    let meeting = m.clone();
    row()
        .key(format!("meeting-row-{}", m.id))
        .role("button")
        .label(format!("Open {title}. {meta}"))
        .focusable(true)
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .radius(10.0)
        .border(1.0, Color::TRANSPARENT)
        .hover_fill(t.surface)
        .hover_border(t.border)
        .focus_ring(1.5, -1.0, t.focus_ring_color())
        .on_press(move |s: &mut AppState| open_meeting(s, &meeting))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(title.to_owned())
                        .font(font(14.0, 700.0).lh(18.0))
                        .color(t.text)
                        .truncate(),
                )
                .child(
                    text(meta)
                        .font(font(12.0, 420.0).lh(16.0))
                        .color(t.muted)
                        .truncate(),
                ),
        )
        .child(badge(status, words, fill))
}

// -----------------------------------------------------------------------------
// Right Stage Router: Finishing -> Live -> Completed Reader -> Idle Empty
// -----------------------------------------------------------------------------

fn stage_pane(s: &AppState, t: &Theme) -> El {
    if let Some(fin) = &s.mtg_deep.finishing {
        return panel(t).key("meeting-finishing-panel").child(scroll_area(
            "meeting-finishing-scroll",
            col()
                .w_full()
                .padding(20.0)
                .child(finishing_card(s, t, fin)),
        ));
    }

    if s.meeting_recording {
        return meeting_live::view(s, t);
    }

    if let Some(detail) = &s.selected_meeting {
        return reader_pane(s, t, detail);
    }

    idle_empty_stage(s, t)
}

fn idle_empty_stage(s: &AppState, t: &Theme) -> El {
    let mut body = col()
        .key("mtg-empty")
        .w_full()
        .max_w(400.0)
        .child(heading(t, "No meeting running"))
        .child(
            text("Capture microphone audio and, when supported, system audio. Follow the live transcript and notes right here, or switch to Share in browser so others can join with a link.")
                .font(font(12.0, 420.0).lh(16.0))
                .color(t.muted)
                .wrap()
                .w_full()
                .pt(4.0),
        );
    if cfg!(target_os = "linux") {
        body = body.child(
            el().w_full()
                .mt(10.0)
                .px(16.0)
                .py(8.0)
                .radius(8.0)
                .border(1.0, t.border)
                .child(
                    text("Meeting Mode on Linux is a preview. System audio comes through PulseAudio or PipeWire, or you can continue with the microphone only.")
                        .font(font(12.0, 420.0).lh(16.0))
                        .color(t.muted)
                        .wrap()
                        .w_full(),
                ),
        );
    }
    body = body.child(
        numbered_steps(
            t,
            &[
                (
                    "Start and talk",
                    "Press Start Meeting when the call begins.",
                ),
                (
                    "Follow along",
                    "Watch the live transcript and notes right here, or share them in your browser.",
                ),
                (
                    "Find it later",
                    "The transcript and audio stay in Past Meetings, with a final report when AI insights are on.",
                ),
            ],
        )
        .pt(22.0),
    );
    if !s.meetings.is_empty() {
        let mut list = col().w_full().gap(2.0).pt(24.0).child(rule(t)).child(
            row()
                .w_full()
                .pt(12.0)
                .pb(2.0)
                .center_y()
                .justify_between()
                .child(overline(t, "Recent"))
                .child(
                    link_button(t, "mtg-open-past", "All past meetings")
                        .on_press(|s: &mut AppState| s.history_open = true),
                ),
        );
        for meeting in s.meetings.iter().take(3) {
            list = list.child(recent_meeting(t, meeting));
        }
        body = body.child(list);
    }
    panel(t).key("meeting-idle-panel").center().child(
        col()
            .key("meeting-idle-scroll")
            .w_full()
            .min_h(0.0)
            .shrink()
            .scroll(ScrollSpec::default())
            .child(col().w_full().px(28.0).py(24.0).center().child(body)),
    )
}

// -----------------------------------------------------------------------------
// Live / Paused Meeting Stage
// -----------------------------------------------------------------------------

pub fn segmented_audio_meter(t: &Theme, key: &'static str, level: f32, base_color: Color) -> El {
    let clamped = level.clamp(0.0, 1.0);
    let segments = 18usize;
    let lit = (clamped * segments as f32).round() as usize;
    let mut bar = row().key(key).w_full().h(10.0).gap(2.0).center_y();
    for i in 0..segments {
        let on = i < lit;
        let col_on = if i >= 15 {
            t.red
        } else if i >= 12 {
            t.amber
        } else {
            base_color
        };
        bar = bar.child(
            el().key(format!("{key}-s-{i}"))
                .grow(1.0)
                .h_full()
                .radius(2.0)
                .fill(if on { col_on } else { t.border.alpha(0.55) }),
        );
    }
    bar
}

pub fn live_qa_block(s: &AppState, t: &Theme, meeting_id: &str) -> El {
    let ask_id = meeting_id.to_string();
    let ask_submit_id = meeting_id.to_string();
    let busy = s.mtg_deep.qa_busy;
    let mut box_col = col().w_full().gap(10.0).child(
        row()
            .center_y()
            .w_full()
            .gap(8.0)
            .child(
                single_line_input_submit(
                    t,
                    "mtg-qa-input",
                    "Ask a question about decisions, blockers, or action items… (Enter)",
                    &s.meeting_question_input,
                    |s| &mut s.meeting_question_input,
                    move |s: &mut AppState, _tx: &mut Tx| {
                        let q = s.meeting_question_input.text.trim().to_string();
                        if !q.is_empty()
                            && !s.mtg_deep.qa_busy
                            && let Some(b) = s.backend.clone()
                        {
                            s.mtg_deep.qa_busy = true;
                            b.ask_meeting_question_deep(ask_submit_id.clone(), q);
                        }
                    },
                )
                .grow(1.0),
            )
            .child(
                pill_button(
                    t,
                    "mtg-qa-send",
                    if busy { "Asking…" } else { "Ask" },
                    Some(&icons::SEND),
                    true,
                )
                .on_press(move |s: &mut AppState| {
                    let q = s.meeting_question_input.text.trim().to_string();
                    if !q.is_empty()
                        && !s.mtg_deep.qa_busy
                        && let Some(b) = s.backend.clone()
                    {
                        s.mtg_deep.qa_busy = true;
                        b.ask_meeting_question_deep(ask_id.clone(), q);
                    }
                }),
            ),
    );

    if let Some(ans) = &s.meeting_last_answer {
        let mut ans_card = col()
            .w_full()
            .padding(14.0)
            .gap(6.0)
            .radius(12.0)
            .fill(t.tint)
            .border(1.0, t.accent.alpha(0.45))
            .child(markdown_view(t, format!("mtg-qa-ans-{meeting_id}"), ans));
        if !s.mtg_deep.qa_citations.is_empty() {
            ans_card = ans_card.child(
                text(format!(
                    "Citations: {}",
                    s.mtg_deep.qa_citations.join(" · ")
                ))
                .font(font(11.5, 480.0))
                .color(t.muted),
            );
        }
        box_col = box_col.child(ans_card);
    }
    box_col
}

// -----------------------------------------------------------------------------
// Completed Meeting Reader & Editor Stage
// -----------------------------------------------------------------------------

fn reader_pane(s: &AppState, t: &Theme, detail: &UiMeetingDetail) -> El {
    let read_only = detail.origin_device_name.is_some();
    let id_play = detail.id.clone();

    // Inline Audio Player Bar (`crate::widgets::audio_player_bar` + `play_meeting_audio`)
    let playback_section = if let Some(path) = &detail.audio_path {
        Some(
            row()
                .w_full()
                .px(20.0)
                .py(10.0)
                .gap(10.0)
                .center_y()
                .child(
                    audio_player_bar(
                        s,
                        t,
                        &format!("mtg-audio-{}", detail.id),
                        path.clone(),
                        detail.duration_sec.max(1) * 1000,
                        Some("Meeting recording".to_string()),
                    )
                    .grow(1.0),
                )
                .child(
                    pill_button(
                        t,
                        "mtg-play-mixed",
                        if s.playback.playing
                            && s.mtg_deep.active_audio_meeting_id.as_deref()
                                == Some(detail.id.as_str())
                        {
                            "Stop Mix"
                        } else {
                            "Play Mix"
                        },
                        Some(&icons::VOLUME),
                        false,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            if s.playback.playing
                                && s.mtg_deep.active_audio_meeting_id.as_deref()
                                    == Some(id_play.as_str())
                            {
                                s.mtg_deep.active_audio_meeting_id = None;
                                b.stop_audio_playback();
                            } else {
                                b.play_meeting_audio(id_play.clone());
                            }
                        }
                    }),
                ),
        )
    } else if detail.has_audio {
        let playing_this = s.playback.playing
            && s.mtg_deep.active_audio_meeting_id.as_deref() == Some(detail.id.as_str());
        Some(
            row()
                .w_full()
                .px(20.0)
                .py(10.0)
                .gap(10.0)
                .center_y()
                .child(
                    pill_button(
                        t,
                        "mtg-play-spooled",
                        if playing_this {
                            "Stop recording"
                        } else {
                            "Play meeting audio"
                        },
                        Some(if playing_this {
                            &icons::SQUARE
                        } else {
                            &icons::PLAY
                        }),
                        true,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            if playing_this {
                                s.mtg_deep.active_audio_meeting_id = None;
                                b.stop_audio_playback();
                            } else {
                                b.play_meeting_audio(id_play.clone());
                            }
                        }
                    }),
                )
                .child(
                    text(if playing_this && s.playback.duration_ms > 0 {
                        format!(
                            "{} / {} · Click any transcript timestamp to seek",
                            fmt_clock(s.playback.position_ms / 1000),
                            fmt_clock(s.playback.duration_ms / 1000)
                        )
                    } else {
                        "Click Play or click any transcript timestamp below to seek.".to_string()
                    })
                    .font(font(12.0, 440.0))
                    .color(t.muted),
                ),
        )
    } else {
        None
    };

    let tab_btn = |tab: MeetingReaderTab, label: String| {
        stage_tab(
            t,
            format!("mtg-tab-{tab:?}"),
            label,
            s.meeting_tab == tab,
            move |s| s.meeting_tab = tab,
        )
    };
    let tabs = row()
        .w_full()
        .px(16.0)
        .py(8.0)
        .gap(6.0)
        .flex_wrap()
        .child(tab_btn(
            MeetingReaderTab::Transcript,
            format!("Transcript ({})", detail.segments.len()),
        ))
        .child(tab_btn(MeetingReaderTab::Notes, "Notes & Reader".into()))
        .child(tab_btn(
            MeetingReaderTab::Insights,
            format!("Insights & Q&A ({})", detail.insights.len()),
        ))
        .child(tab_btn(
            MeetingReaderTab::Summary,
            "Reports & Summary".into(),
        ));

    let body = match s.meeting_tab {
        MeetingReaderTab::Transcript => transcript_body(s, t, detail, read_only),
        MeetingReaderTab::Notes => notes_editor_body(s, t, detail, read_only),
        MeetingReaderTab::Insights => insights_and_qa_body(s, t, detail),
        MeetingReaderTab::Summary => reports_and_summary_body(s, t, detail, read_only),
    };

    let mut scroll_content = col().w_full().gap(0.0);
    if !read_only {
        scroll_content = scroll_content.child(
            col()
                .w_full()
                .px(20.0)
                .pt(14.0)
                .child(processing_status_card(s, t, detail)),
        );
    }
    scroll_content = scroll_content.child(body);

    col()
        .key("meeting-reader-panel")
        .gap(12.0)
        .child(meeting_reader::header(s, t, detail))
        .child(
            panel(t)
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .children(playback_section)
                .child(tabs)
                .child(divider(t))
                .child(scroll_area("meeting-reader-scroll", scroll_content)),
        )
}

fn transcript_body(s: &AppState, t: &Theme, detail: &UiMeetingDetail, read_only: bool) -> El {
    let mut list = col().w_full().padding(18.0).gap(10.0);

    // Inline speaker rename banner (triggered by clicking any speaker name)
    if !read_only && let Some(from_name) = s.meeting_extra.speaker_rename_key.clone() {
        let mid_rn = detail.id.clone();
        let from_apply = from_name.clone();
        list = list.child(
            row()
                .key("mtg-speaker-rename-bar")
                .w_full()
                .padding(10.0)
                .gap(8.0)
                .center_y()
                .radius(10.0)
                .fill(t.tint)
                .border(1.0, t.accent.alpha(0.5))
                .child(
                    text(format!("Rename \"{from_name}\" to:"))
                        .font(font(12.2, 560.0))
                        .color(t.text),
                )
                .child(
                    single_line_input(
                        t,
                        "mtg-sp-rename-in",
                        "New speaker name…",
                        &s.meeting_extra.speaker_rename_input,
                        |s| &mut s.meeting_extra.speaker_rename_input,
                    )
                    .grow(1.0),
                )
                .child(
                    pill_button(t, "mtg-sp-rename-ok", "Apply", Some(&icons::CHECK), true)
                        .on_press(move |s: &mut AppState| {
                            let to = s.meeting_extra.speaker_rename_input.text.trim().to_string();
                            if !to.is_empty() && to != from_apply {
                                if let Some(b) = s.backend.clone() {
                                    b.rename_meeting_speaker(
                                        mid_rn.clone(),
                                        from_apply.clone(),
                                        to,
                                    );
                                } else {
                                    s.meeting_extra.speaker_rename_key = None;
                                }
                            } else {
                                s.meeting_extra.speaker_rename_key = None;
                            }
                        }),
                )
                .child(
                    pill_button(t, "mtg-sp-rename-x", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.meeting_extra.speaker_rename_key = None),
                ),
        );
    }

    if detail.segments.is_empty() {
        list = list.child(empty_state(
            t,
            &icons::AUDIO_LINES,
            "No transcript lines yet",
            "Spoken dialogue from your microphone and meeting audio will appear here.",
        ));
    } else {
        for (idx, seg) in detail.segments.iter().enumerate() {
            let tone = parse_hex_color(&seg.speaker_color, speaker_tone(t, idx));
            let is_editing =
                !read_only && s.mtg_deep.inline_edit_line_id.as_deref() == Some(seg.id.as_str());
            let sp_click = seg.speaker.clone();
            let seek_mid = detail.id.clone();
            let seek_path = detail.audio_path.clone();
            let start_ms = (seg.start_sec.max(0.0) * 1000.0) as u64;
            let has_audio = detail.has_audio || detail.audio_path.is_some();

            let mut seg_col = col().grow(1.0).min_w(0.0).gap(6.0);

            let mut head = row()
                .w_full()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .justify_between()
                .child(
                    row()
                        .flex_wrap()
                        .grow(1.0)
                        .min_w(140.0)
                        .gap(8.0)
                        .center_y()
                        .child(if read_only {
                            text(seg.speaker.clone())
                                .truncate()
                                .max_w(185.0)
                                .help(seg.speaker.clone())
                                .font(font(12.5, 620.0))
                                .color(tone)
                        } else {
                            row()
                                .key(format!("seg-sp-btn-{}", seg.id))
                                .role("button")
                                .label(format!("Rename speaker {}", seg.speaker))
                                .focusable(true)
                                .gap(4.0)
                                .center_y()
                                .px(4.0)
                                .py(2.0)
                                .radius(5.0)
                                .hover_fill(t.hover)
                                .on_press(move |s: &mut AppState| {
                                    s.meeting_extra.speaker_rename_key = Some(sp_click.clone());
                                    s.meeting_extra.speaker_rename_input = TextEdit::new(&sp_click);
                                })
                                .child(
                                    text(seg.speaker.clone())
                                        .truncate()
                                        .max_w(185.0)
                                        .help(seg.speaker.clone())
                                        .font(font(12.5, 620.0))
                                        .color(tone),
                                )
                                .child(icon(&icons::EDIT, 10.5).color(t.faint))
                        })
                        .child(
                            row()
                                .key(format!("seg-ts-{}", seg.id))
                                .role("button")
                                .label(format!(
                                    "Seek audio to {}",
                                    fmt_clock(seg.start_sec.max(0.0) as u64)
                                ))
                                .focusable(true)
                                .px(6.0)
                                .h(20.0)
                                .gap(4.0)
                                .center()
                                .radius(6.0)
                                .fill(t.field)
                                .hover_fill(t.tint)
                                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                    if !has_audio {
                                        s.toast(
                                            "No saved audio available to seek",
                                            ToastTone::Info,
                                            tx,
                                        );
                                        return;
                                    }
                                    if let Some(b) = s.backend.clone() {
                                        if let Some(p) = &seek_path {
                                            b.play_audio_at(p.clone(), start_ms);
                                        } else {
                                            let same =
                                                s.mtg_deep.active_audio_meeting_id.as_deref()
                                                    == Some(seek_mid.as_str());
                                            b.play_meeting_audio_at(
                                                seek_mid.clone(),
                                                start_ms,
                                                same,
                                            );
                                        }
                                    }
                                })
                                .child(icon(&icons::PLAY, 9.0).color(t.accent_soft))
                                .child(
                                    text(fmt_clock(seg.start_sec.max(0.0) as u64))
                                        .font(font(11.2, 500.0))
                                        .color(t.muted),
                                ),
                        )
                        .child(if seg.channel_label.is_empty() {
                            el()
                        } else {
                            badge(seg.channel_label.clone(), t.muted, t.field)
                        }),
                );

            if !read_only && !is_editing {
                let edit_id = seg.id.clone();
                let edit_sp = seg.speaker.clone();
                let edit_txt = seg.text.clone();
                head = head.child(
                    pill_button(t, format!("seg-edit-{}", seg.id), "Edit", None, false).on_press(
                        move |s: &mut AppState| {
                            s.mtg_deep.inline_edit_line_id = Some(edit_id.clone());
                            s.mtg_deep.inline_edit_speaker = TextEdit::new(&edit_sp);
                            s.mtg_deep.inline_edit_text = TextEdit::new(&edit_txt);
                        },
                    ),
                );
            }
            seg_col = seg_col.child(head);

            if is_editing {
                let mid_save = detail.id.clone();
                let line_id = seg.id.clone();
                let orig_sp = seg.speaker.clone();
                let orig_txt = seg.text.clone();
                seg_col = seg_col
                    .child(single_line_input(
                        t,
                        "seg-inline-sp",
                        "Speaker name…",
                        &s.mtg_deep.inline_edit_speaker,
                        |s| &mut s.mtg_deep.inline_edit_speaker,
                    ))
                    .child(
                        col()
                            .key("seg-inline-txt-box")
                            .w_full()
                            .h(74.0)
                            .padding(10.0)
                            .radius(8.0)
                            .fill(t.field)
                            .border(1.0, t.border)
                            .clip_rounded(8.0)
                            .scroll(ScrollSpec::default())
                            .child(
                                text_input(
                                    &s.mtg_deep.inline_edit_text,
                                    font(13.5, 430.0).lh(19.5),
                                )
                                .key("seg-inline-txt")
                                .label("Transcript line text")
                                .w_full()
                                .color(t.text)
                                .on_edit(|s: &mut AppState| &mut s.mtg_deep.inline_edit_text),
                            ),
                    )
                    .child(
                        row()
                            .w_full()
                            .justify_end()
                            .gap(6.0)
                            .child(
                                pill_button(t, "seg-inline-cancel", "Cancel", None, false)
                                    .on_press(|s: &mut AppState| {
                                        s.mtg_deep.inline_edit_line_id = None;
                                    }),
                            )
                            .child(
                                pill_button(
                                    t,
                                    "seg-inline-save",
                                    "Save",
                                    Some(&icons::CHECK),
                                    true,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        let next_txt =
                                            s.mtg_deep.inline_edit_text.text.trim().to_string();
                                        let next_sp =
                                            s.mtg_deep.inline_edit_speaker.text.trim().to_string();
                                        if next_txt.is_empty() {
                                            return;
                                        }
                                        let edit = MeetingLineEdit {
                                            id: line_id.clone(),
                                            text: (next_txt != orig_txt)
                                                .then_some(next_txt.clone()),
                                            speaker: (!next_sp.is_empty() && next_sp != orig_sp)
                                                .then_some(next_sp.clone()),
                                        };
                                        if edit.text.is_none() && edit.speaker.is_none() {
                                            s.mtg_deep.inline_edit_line_id = None;
                                            return;
                                        }
                                        if let Some(b) = s.backend.clone() {
                                            b.edit_meeting_line(mid_save.clone(), edit);
                                        } else {
                                            if let Some(sel) = &mut s.selected_meeting
                                                && let Some(row_seg) = sel
                                                    .segments
                                                    .iter_mut()
                                                    .find(|x| x.id == line_id)
                                            {
                                                row_seg.text = next_txt;
                                                if !next_sp.is_empty() {
                                                    row_seg.speaker = next_sp;
                                                }
                                            }
                                            s.mtg_deep.inline_edit_line_id = None;
                                        }
                                    },
                                ),
                            ),
                    );
            } else {
                seg_col = seg_col.child(
                    text(seg.text.clone())
                        .font(font(14.0, 430.0).lh(21.0))
                        .color(t.text)
                        .wrap()
                        .w_full()
                        .selectable(true),
                );
            }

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
                    .child(seg_col),
            );
        }
    }

    // Screenshots gallery strip below transcript
    list = list.child(
        col()
            .w_full()
            .pt(6.0)
            .child(screenshots_strip(s, t, &detail.id)),
    );

    list
}

fn notes_editor_body(s: &AppState, t: &Theme, detail: &UiMeetingDetail, read_only: bool) -> El {
    let mid = detail.id.clone();
    let existing = detail.notes_markdown.clone();
    let copy_notes = if !detail.notes_markdown.trim().is_empty() {
        detail.notes_markdown.clone()
    } else if !detail.captured_notes_markdown.trim().is_empty() {
        detail.captured_notes_markdown.clone()
    } else {
        detail.summary_markdown.clone()
    };

    let mut page_col = col().w_full().padding(20.0).gap(14.0);

    if s.meeting_extra.notes_editing && !read_only {
        page_col = page_col
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(
                        text("Edit Meeting Notes (Markdown)")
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
                col()
                    .key("mtg-notes-editor-box")
                    .w_full()
                    .h(240.0)
                    .padding(14.0)
                    .radius(12.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .clip_rounded(12.0)
                    .scroll(ScrollSpec::default())
                    .child(
                        text_input(&s.meeting_extra.notes_draft, font(14.0, 430.0).lh(21.0))
                            .key("mtg-notes-editor")
                            .label("Meeting notes markdown")
                            .w_full()
                            .color(t.text)
                            .placeholder("Write or refine meeting notes…", t.faint)
                            .on_edit(|s: &mut AppState| &mut s.meeting_extra.notes_draft),
                    ),
            );
    } else {
        let mut actions = row().gap(6.0);
        if !read_only {
            actions = actions
                .child(
                    pill_button(t, "mtg-notes-edit", "Edit Notes", Some(&icons::EDIT), false)
                        .on_press(move |s: &mut AppState| {
                            s.meeting_extra.notes_draft = TextEdit::new(&existing);
                            s.meeting_extra.notes_editing = true;
                        }),
                )
                .child(
                    pill_button(
                        t,
                        "mtg-notes-full-ed",
                        "Full Reader Editor",
                        Some(&icons::BOOK),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        if let Some(det) = s.selected_meeting.as_ref() {
                            s.mtg_deep.reader_editor =
                                Some(MeetingReaderEditorState::open(det, ReaderEditorMode::Edit));
                        }
                    }),
                );
        }
        actions = actions.child(
            pill_button(t, "mtg-notes-copy", "Copy", Some(&icons::COPY), false).on_press(
                move |s: &mut AppState, tx: &mut Tx| {
                    if !copy_notes.trim().is_empty() {
                        s.copy_text("mtg-notes-cp", copy_notes.clone(), tx);
                        s.toast("Meeting notes copied", ToastTone::Success, tx);
                    }
                },
            ),
        );

        let rendered_notes = if !detail.notes_markdown.trim().is_empty() {
            Some(detail.notes_markdown.as_str())
        } else if !detail.captured_notes_markdown.trim().is_empty() {
            Some(detail.captured_notes_markdown.as_str())
        } else {
            None
        };

        page_col = page_col
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(text("Meeting Notes").font(font(15.5, 650.0)).color(t.text))
                    .child(actions),
            )
            .child(
                el().w_full()
                    .padding(16.0)
                    .radius(12.0)
                    .fill(t.surface)
                    .border(1.0, t.border)
                    .child(if let Some(md) = rendered_notes {
                        markdown_view(t, format!("mtg-notes-md-{}", detail.id), md)
                    } else {
                        text("No meeting notes yet. Click Edit Notes to add Markdown notes.")
                            .font(font(14.0, 430.0).lh(22.0))
                            .color(t.muted)
                            .wrap()
                            .w_full()
                    }),
            );
    }

    // Agent Annotations section (Summary, Tags, Notes, External Refs)
    let mut ann_card = card(t).key("mtg-agent-ann-card").gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "Agent notes & annotations"))
            .child(if !read_only {
                pill_button(
                    t,
                    "mtg-ann-edit-btn",
                    if detail.agent_annotation.is_some() {
                        "Edit Agent Notes"
                    } else {
                        "Add Agent Notes"
                    },
                    Some(&icons::NOTEBOOK),
                    false,
                )
                .on_press(|s: &mut AppState| {
                    if let Some(det) = s.selected_meeting.as_ref() {
                        s.mtg_deep.reader_editor =
                            Some(MeetingReaderEditorState::open(det, ReaderEditorMode::Agent));
                    }
                })
            } else {
                el()
            }),
    );

    if let Some(ann) = &detail.agent_annotation {
        if let Some(sum) = ann.summary.as_deref().filter(|v| !v.trim().is_empty()) {
            ann_card = ann_card.child(
                text(sum.to_string())
                    .font(font(13.5, 600.0))
                    .color(t.text)
                    .wrap()
                    .w_full(),
            );
        }
        if !ann.tags.is_empty() {
            let mut tag_row = row().w_full().gap(6.0).flex_wrap();
            for tag in &ann.tags {
                tag_row = tag_row.child(
                    badge(format!("#{tag}"), t.accent_soft, t.tint).key(format!("ann-tag-{tag}")),
                );
            }
            ann_card = ann_card.child(tag_row);
        }
        if let Some(notes) = ann.notes.as_deref().filter(|v| !v.trim().is_empty()) {
            ann_card = ann_card.child(markdown_view(
                t,
                format!("mtg-ann-notes-md-{}", detail.id),
                notes,
            ));
        }
    } else {
        ann_card = ann_card.child(
            text("Attach structured summary, tags, and notes separate from the transcript.")
                .font(font(12.2, 420.0))
                .color(t.muted),
        );
    }

    page_col.child(ann_card)
}

fn insights_and_qa_body(s: &AppState, t: &Theme, detail: &UiMeetingDetail) -> El {
    let mut box_col = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(section_label(t, "Ask this meeting"))
        .child(live_qa_block(s, t, &detail.id))
        .child(section_label(t, "Action items & insights"));

    if detail.insights.is_empty() {
        box_col = box_col.child(empty_state(
            t,
            &icons::SPARKLES,
            "No insights extracted yet",
            "Use Regenerate Insights above or enable AI insights during a meeting to extract decisions and action items.",
        ));
    } else {
        for ins in &detail.insights {
            let (fg, bg) = match ins.kind.as_str() {
                "decision" => (t.green_text, t.green_wash),
                "question" => (t.amber_text, t.amber_wash),
                _ => (t.accent_soft, t.tint),
            };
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
                    .child(badge(ins.kind.replace('_', " ").to_uppercase(), fg, bg))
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

fn reports_and_summary_body(
    s: &AppState,
    t: &Theme,
    detail: &UiMeetingDetail,
    read_only: bool,
) -> El {
    let report_body = detail
        .reader_report
        .as_ref()
        .filter(|r| !r.markdown.trim().is_empty())
        .map(|r| r.markdown.as_str())
        .or_else(|| {
            (!detail.summary_markdown.trim().is_empty()).then_some(detail.summary_markdown.as_str())
        });

    let mut page_col = col().w_full().padding(20.0).gap(14.0).child(
        card(t)
            .gap(10.0)
            .child(section_label(t, "Executive summary & report"))
            .child(if let Some(md) = report_body {
                markdown_view(t, format!("mtg-summary-md-{}", detail.id), md)
            } else {
                text("No executive summary or final report generated yet for this meeting.")
                    .font(font(13.8, 430.0).lh(21.5))
                    .color(t.muted)
                    .wrap()
                    .w_full()
            }),
    );

    if !read_only {
        page_col = page_col.child(custom_report_section(s, t, &detail.id));
    }

    page_col
}
