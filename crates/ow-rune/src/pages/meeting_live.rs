//! The Meeting Mode stage while a meeting records.

use crate::bridge_meeting::meeting_shot_media_key;
use crate::media::make_demo_screenshot;
use crate::pages::meeting::{live_qa_block, segmented_audio_meter};
use crate::state::{AppState, ToastTone};
use crate::state_meeting::FinishingMeetingState;
use crate::theme::{Theme, blend, font};
use crate::widgets::{
    fmt_clock, link_button, markdown_view, panel, pill_button, single_line_input,
};
use ow_app::controller::UiMeetingDetail;
use ow_app::phase8_dtos::MeetingUpdatePatch;
use rune::{
    Color, Cursor, El, ScrollSpec, Span, TextEdit, Tx, col, el, rich, row, text, text_input,
};

const TRANSCRIPT: u8 = 0;
const NOTES: u8 = 1;
const ASK: u8 = 2;

fn live_id(s: &AppState) -> String {
    s.active_meeting_id
        .clone()
        .or_else(|| s.selected_meeting.as_ref().map(|m| m.id.clone()))
        .unwrap_or_else(|| "live".to_string())
}

#[must_use]
pub fn view(s: &AppState, t: &Theme) -> El {
    let id = live_id(s);
    let detail = s.selected_meeting.as_ref().filter(|d| d.id == id);
    panel(t)
        .key("meeting-live-panel")
        .padding(16.0)
        .gap(12.0)
        .child(on_air(s, t))
        .child(workspace(s, t, detail))
}

fn pause_or_resume(s: &mut AppState) {
    let pause = !s.meeting_paused;
    match s.backend.clone() {
        Some(b) => b.pause_or_resume_meeting(live_id(s), pause),
        None => s.meeting_paused = pause,
    }
}

fn end(s: &mut AppState, tx: &mut Tx) {
    let Some(b) = s.backend.clone() else {
        s.meeting_recording = false;
        s.meeting_paused = false;
        s.toast("Ended demo meeting", ToastTone::Success, tx);
        return;
    };
    let id = live_id(s);
    let typed = s.mtg_deep.live_title_input.text.trim();
    let title = match (&s.selected_meeting, typed) {
        (Some(meeting), "") => meeting.title.clone(),
        (None, "") => "Meeting".to_string(),
        _ => typed.to_string(),
    };
    s.meeting_busy = true;
    s.mtg_deep.finishing = Some(FinishingMeetingState {
        id: id.clone(),
        title,
        background_available: false,
        finalization: None,
    });
    b.end_meeting(id);
}

/// Saves the title box: on Enter, and when the cursor leaves it.
fn save_title(s: &mut AppState) {
    let title = s.mtg_deep.live_title_input.text.trim().to_string();
    let id = live_id(s);
    let saved = s
        .selected_meeting
        .as_ref()
        .is_some_and(|m| m.id == id && m.title == title);
    if title.is_empty() || saved {
        return;
    }
    if let Some(b) = s.backend.clone() {
        b.update_meeting(
            id,
            MeetingUpdatePatch {
                title: Some(title),
                ..Default::default()
            },
        );
    }
}

fn on_air(s: &AppState, t: &Theme) -> El {
    let paused = s.meeting_paused;
    let (tone, words) = if paused {
        (t.amber, t.amber_text)
    } else {
        (t.red, t.red_text)
    };
    let wash = |amount| blend(t.surface, tone, amount);
    let mut status = row()
        .gap(10.0)
        .center_y()
        .child(el().size(11.0, 11.0).radius(5.5).fill(tone))
        .child(
            text(if paused { "PAUSED" } else { "ACTIVE" })
                .font(font(12.0, 700.0).lh(16.0))
                .color(words),
        );
    if let Some(sources) = heard(s) {
        status = status.child(
            el().px(9.0)
                .py(2.0)
                .radius(9.0)
                .fill(t.text.alpha(0.08))
                .child(
                    text(sources)
                        .font(font(11.0, 600.0).lh(15.0))
                        .color(t.muted),
                ),
        );
    }
    let mut card = col()
        .key("mtg-live-onair")
        .w_full()
        .padding(16.0)
        .gap(10.0)
        .radius(14.0)
        .gradient(wash(0.26), wash(0.06))
        .border(1.0, tone.alpha(0.42))
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .flex_wrap()
                .child(status.grow(1.0).min_w(130.0).flex_wrap())
                .child(
                    text(fmt_clock(s.meeting_elapsed_secs))
                        .font(font(24.0, 700.0).lh(30.0))
                        .color(t.text),
                )
                .child(
                    round_button(
                        t,
                        "meeting-pause-btn",
                        if paused { "Resume" } else { "Pause" },
                    )
                    .w(96.0)
                    .fill(t.text.alpha(0.10))
                    .border(1.0, t.border_strong)
                    .on_press(pause_or_resume),
                )
                .child(
                    round_button(t, "meeting-stop-btn", "End")
                        .w(84.0)
                        .fill(t.red)
                        .on_press(end),
                ),
        )
        .child(title_input(s, t))
        .child(levels(s, t));
    if let Some(message) = &s.mtg_deep.live_note_taker_message {
        card = card.child(line(message, t.accent_soft));
    }
    let capture = s.mtg_deep.live_capture_status.as_ref();
    if let Some(message) = capture.map(|c| c.message.trim())
        && !paused
        && !message.is_empty()
    {
        card = card.child(line(message, t.amber_text));
    }
    card
}

fn line(words: &str, tone: Color) -> El {
    text(words.to_owned())
        .font(font(12.0, 480.0).lh(16.0))
        .color(tone)
        .wrap()
        .w_full()
}

/// Which sources reached the recording, once the first status has arrived.
fn heard(s: &AppState) -> Option<&'static str> {
    let Some(capture) = &s.mtg_deep.live_capture_status else {
        return s.backend.is_none().then_some("Mic + System audio");
    };
    match (capture.mic_available, capture.loopback_available) {
        (true, true) => Some("Mic + System audio"),
        (true, false) => Some("Mic only"),
        (false, true) => Some("System audio"),
        (false, false) => None,
    }
}

fn round_button(t: &Theme, key: &'static str, label: &'static str) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(44.0)
        .center()
        .radius(16.0)
        .hover_brightness(1.08)
        .press_brightness(0.92)
        .focus_ring(2.0, 1.5, t.focus_ring_color())
        .child(
            text(label)
                .font(font(13.0, 700.0).lh(18.0))
                .color(if label == "End" { Color::WHITE } else { t.text })
                .a11y_hidden(),
        )
}

fn title_input(s: &AppState, t: &Theme) -> El {
    row()
        .w_full()
        .h(32.0)
        .px(12.0)
        .center_y()
        .radius(8.0)
        .fill(t.sunken)
        .border(1.0, t.border)
        .focus_within_ring(1.5, 0.0, t.focus_ring_color())
        .child(
            text_input(&s.mtg_deep.live_title_input, font(13.0, 500.0).lh(18.0))
                .key("mtg-live-title-in")
                .label("Meeting title")
                .single_line()
                .no_focus_ring()
                .grow(1.0)
                .min_w(0.0)
                .color(t.text)
                .placeholder("Name this meeting", t.faint)
                .on_edit(|s: &mut AppState| &mut s.mtg_deep.live_title_input)
                .on_submit(|s: &mut AppState, _: &mut Tx| save_title(s))
                .on_focus_change(|s: &mut AppState, focused, _: &mut Tx| {
                    if !focused {
                        save_title(s);
                    }
                }),
        )
}

/// How loud the microphone and the computer are, so a silent source shows at once.
fn levels(s: &AppState, t: &Theme) -> El {
    let capture = s.mtg_deep.live_capture_status.as_ref();
    let mic = !s.meeting_paused && capture.is_none_or(|c| c.mic_receiving);
    let system = !s.meeting_paused
        && s.mtg_deep.capture_system_audio
        && capture.is_none_or(|c| c.loopback_receiving);
    let level = |on: bool, value: f32| if on { value } else { 0.0 };
    let meter = |name: &'static str, bar: El| {
        row()
            .grow(1.0)
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(text(name).font(font(11.0, 420.0).lh(14.0)).color(t.muted))
            .child(bar.h(4.0).grow(1.0))
    };
    row()
        .w_full()
        .gap(16.0)
        .child(meter(
            "Mic",
            segmented_audio_meter(
                t,
                "mtg-live-mic-bar",
                level(mic, s.mtg_deep.live_mic_level),
                t.green,
            ),
        ))
        .child(meter(
            if s.mtg_deep.capture_system_audio {
                "System"
            } else {
                "System off"
            },
            segmented_audio_meter(
                t,
                "mtg-live-sys-bar",
                level(system, s.mtg_deep.live_loopback_level),
                t.accent,
            ),
        ))
}

fn workspace(s: &AppState, t: &Theme, detail: Option<&UiMeetingDetail>) -> El {
    let tab = s.mtg_deep.live_workspace_tab;
    let shared = s
        .server_statuses
        .as_ref()
        .is_some_and(|st| st.meeting_dashboard.running);
    let body = match tab {
        NOTES => notes(t, detail),
        ASK => live_qa_block(s, t, &live_id(s)),
        _ => transcript(s, t, detail),
    };
    let mut card = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .radius(12.0)
        .fill(t.surface)
        .border(1.0, t.border)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .flex_wrap()
                .child(stage_tab(
                    t,
                    "mtg-live-tab-0",
                    "Transcript",
                    tab == TRANSCRIPT,
                    |s| {
                        s.mtg_deep.live_workspace_tab = TRANSCRIPT;
                    },
                ))
                .child(stage_tab(
                    t,
                    "mtg-live-tab-1",
                    "Notes & Insights",
                    tab == NOTES,
                    |s| {
                        s.mtg_deep.live_workspace_tab = NOTES;
                    },
                ))
                .child(stage_tab(t, "mtg-live-tab-2", "Ask", tab == ASK, |s| {
                    s.mtg_deep.live_workspace_tab = ASK;
                }))
                .child(el().grow(1.0))
                .child(
                    el().px(10.0)
                        .py(2.0)
                        .radius(8.0)
                        .border(1.0, t.border)
                        .child(
                            text(if shared {
                                "Shared in browser"
                            } else {
                                "Just me · In app"
                            })
                            .font(font(11.0, 600.0).lh(15.0))
                            .color(t.muted),
                        ),
                ),
        )
        .child(
            col()
                .key("meeting-live-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .radius(8.0)
                .fill(t.sunken)
                .scroll(ScrollSpec {
                    stick_bottom: tab == TRANSCRIPT,
                })
                .child(body.px(14.0).py(10.0)),
        );
    if tab == NOTES {
        card = card.child(note_entry(s, t));
    }
    card.child(screenshot_bar(s, t))
}

/// One of the tabs above a meeting's words.
pub fn stage_tab(
    t: &Theme,
    key: impl Into<String>,
    label: impl Into<String>,
    on: bool,
    open: impl Fn(&mut AppState) + 'static,
) -> El {
    let label = label.into();
    el().key(key.into())
        .role("tab")
        .label(label.clone())
        .checked(on)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(26.0)
        .px(11.0)
        .center()
        .radius(8.0)
        .fill(if on {
            blend(t.surface, t.accent, 0.16)
        } else {
            Color::TRANSPARENT
        })
        .border(
            1.0,
            if on {
                t.accent.alpha(0.36)
            } else {
                Color::TRANSPARENT
            },
        )
        .hover_fill(if on { t.tint } else { t.hover })
        .focus_ring(1.5, 0.0, t.focus_ring_color())
        .on_press(move |s: &mut AppState| open(s))
        .child(
            text(label)
                .font(font(12.0, 600.0).lh(16.0))
                .color(if on { t.accent_soft } else { t.muted })
                .a11y_hidden(),
        )
}

fn transcript(s: &AppState, t: &Theme, detail: Option<&UiMeetingDetail>) -> El {
    let mut lines = col().w_full().gap(8.0);
    let segments = detail.map_or(&[][..], |d| &d.segments);
    if segments.is_empty() && s.mtg_deep.live_captions.is_empty() {
        return lines.child(
            text(if s.meeting_paused {
                "Recording paused."
            } else {
                "Listening… The transcript appears here as people speak."
            })
            .font(font(13.0, 440.0).lh(18.0))
            .color(t.muted),
        );
    }
    for segment in segments {
        let lead = format!(
            "{} · {}",
            fmt_clock(segment.start_sec.max(0.0) as u64),
            segment.speaker
        );
        let bold = Span::new(0, lead.len()).bold();
        lines = lines.child(
            rich(format!("{lead} — {}", segment.text), vec![bold])
                .key(format!("live-seg-{}", segment.id))
                .font(font(15.0, 430.0).lh(25.0))
                .color(t.text)
                .selectable(true)
                .wrap()
                .w_full(),
        );
    }
    for caption in &s.mtg_deep.live_captions {
        let who = if caption.channel == "mic" {
            "You"
        } else {
            "Others"
        };
        let words = format!("{who}, speaking: {}", caption.text);
        let slanted = Span::new(0, words.len()).italic();
        lines = lines.child(
            rich(words, vec![slanted])
                .key(format!("live-cap-{}", caption.channel))
                .font(font(15.0, 430.0).lh(25.0))
                .color(t.body)
                .wrap()
                .w_full(),
        );
    }
    lines
}

fn notes(t: &Theme, detail: Option<&UiMeetingDetail>) -> El {
    let words = detail
        .and_then(|d| {
            [
                &d.notes_markdown,
                &d.captured_notes_markdown,
                &d.summary_markdown,
            ]
            .into_iter()
            .find(|each| !each.trim().is_empty())
        })
        .cloned();
    let list = col().w_full();
    match words {
        Some(words) => list.child(markdown_view(t, "mtg-live-notes-md", &words)),
        None => list.child(
            text("No notes yet. Add one below; it is saved with the time.")
                .font(font(13.0, 440.0).lh(18.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        ),
    }
}

fn note_entry(s: &AppState, t: &Theme) -> El {
    row()
        .center_y()
        .w_full()
        .gap(8.0)
        .child(
            single_line_input(
                t,
                "mtg-live-note-in",
                "Jot a timestamped note…",
                &s.mtg_deep.live_note_input,
                |s| &mut s.mtg_deep.live_note_input,
            )
            .grow(1.0),
        )
        .child(
            pill_button(t, "mtg-live-note-add", "Add", None, false).on_press(
                |s: &mut AppState, tx: &mut Tx| {
                    let note = s.mtg_deep.live_note_input.text.trim().to_string();
                    if note.is_empty() {
                        return;
                    }
                    match s.backend.clone() {
                        Some(b) => b.add_live_meeting_note(live_id(s), note),
                        None => {
                            s.mtg_deep.live_note_input = TextEdit::new("");
                            s.toast("Added note (demo)", ToastTone::Success, tx);
                        }
                    }
                },
            ),
        )
}

fn snap(s: &mut AppState, tx: &mut Tx) {
    if s.meeting_paused || s.mtg_deep.screenshots.capturing {
        return;
    }
    let id = live_id(s);
    if let Some(b) = s.backend.clone() {
        s.mtg_deep.screenshots.capturing = true;
        b.open_meeting_snap_picker(id);
        return;
    }
    let number = s.mtg_deep.screenshots.shots.len() + 1;
    let shot_id = format!("demo-shot-{number}");
    s.media.insert(
        meeting_shot_media_key(&id, &shot_id),
        make_demo_screenshot((number % 3) as u8, 640, 400),
    );
    s.mtg_deep.screenshots.for_meeting_id = Some(id);
    s.mtg_deep
        .screenshots
        .shots
        .push(ow_meeting::screenshots::MeetingScreenshot {
            id: shot_id,
            seconds: s.meeting_elapsed_secs,
        });
    s.toast("Captured demo meeting screenshot", ToastTone::Success, tx);
}

fn screenshot_bar(s: &AppState, t: &Theme) -> El {
    let shots = &s.mtg_deep.screenshots;
    let taken = if shots.for_meeting_id.as_deref() == Some(live_id(s).as_str()) {
        shots.shots.len()
    } else {
        0
    };
    let status = match (&shots.error, taken) {
        (Some(error), _) => error.clone(),
        (None, 0) => "Saved with recording".to_string(),
        (None, 1) => "1 screenshot, saved with recording".to_string(),
        (None, n) => format!("{n} screenshots, saved with recording"),
    };
    let mut bar = row()
        .w_full()
        .h(30.0)
        .px(8.0)
        .gap(16.0)
        .center_y()
        .child(
            link_button(
                t,
                "mtg-shot-snap-btn",
                if shots.capturing {
                    "Capturing…"
                } else {
                    "Snap screenshot"
                },
            )
            .opacity(if s.meeting_paused || shots.capturing {
                0.5
            } else {
                1.0
            })
            .on_press(snap),
        )
        .child(
            text(status)
                .font(font(12.0, 420.0).lh(16.0))
                .color(if shots.error.is_some() {
                    t.red_text
                } else {
                    t.muted
                })
                .truncate()
                .min_w(0.0),
        );
    if taken > 0 {
        bar = bar.child(link_button(t, "mtg-shots-open-gal", "View").on_press(
            |s: &mut AppState| {
                s.mtg_deep.screenshots.gallery_open = true;
                s.mtg_deep.screenshots.notice = None;
                s.mtg_deep.screenshots.error = None;
            },
        ));
    }
    bar
}
