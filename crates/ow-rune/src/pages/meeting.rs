//! Meeting Mode screen wired directly to `AppController` with full deep parity:
//! Setup Wizard, Live Audio Capture & Dual Meters, Live Captions & Notes,
//! Post-Meeting Finalization Progress & Step Reruns, Custom Reports, MCP Agent Card &
//! Reasoning Effort Levels, Interrupted Meeting Recovery, Screenshots Gallery,
//! Editable Transcript Lines (`MeetingLine`), Full Reader/Annotations Editor,
//! Inline Audio Player Bar + Timestamp Click-to-Seek, Reference Chips, and Multi-Select
//! Past Meetings ZIP Export.

use crate::icons;
use crate::pages::meeting_setup::{
    agent_card, build_reader_html, build_reader_markdown, build_reader_txt, custom_report_section,
    finishing_card, processing_status_card, recovery_banner, screenshots_strip,
};
use crate::state::{
    AppState, ConfirmAction, ConfirmDialogState, DropdownMenu, MeetingReaderTab, SettingsGroup,
    ToastTone,
};
use crate::state_meeting::{
    FinishingMeetingState, MeetingReaderEditorState, MeetingSetupMode, NoteTakerChoice,
    ReaderEditorMode,
};
use crate::theme::{Theme, font, parse_hex_color, speaker_tone};
use crate::widgets::{
    audio_player_bar, badge, card, danger_button, divider, empty_state, fmt_clock, heading,
    icon_button, markdown_view, panel, pill_button, ref_chip, scroll_area, section_label,
    short_timestamp, single_line_input, single_line_input_submit, switch,
};
use ow_app::controller::{UiAppSettingsPatch, UiMeetingDetail, UiMeetingSummary};
use ow_app::phase8_dtos::{MeetingLineEdit, MeetingUpdatePatch};
use ow_meeting::export::ReaderFormat;
use rune::{Color, El, ScrollSpec, TextEdit, Tx, col, el, icon, row, text, text_input};

#[must_use]
pub fn view(s: &AppState, t: &Theme, wide: bool, _content_w: f32) -> El {
    let stage = stage_pane(s, t);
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
                    .w(340.0)
                    .h_full()
                    .scroll(ScrollSpec::default())
                    .child(left_column(s, t).w(340.0)),
            )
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
                    .padding(14.0)
                    .pb(96.0)
                    .gap(14.0)
                    .child(left_column(s, t))
                    .child(stage.w_full().min_h(520.0)),
            )
    }
}

fn left_column(s: &AppState, t: &Theme) -> El {
    let mut column = col().gap(12.0).pb(18.0);
    if !s.settings.meeting_mode_intro_seen && !s.mtg_deep.welcome_dismissed {
        column = column.child(
            col()
                .key("mtg-welcome-banner")
                .w_full()
                .padding(12.0)
                .gap(7.0)
                .radius(12.0)
                .fill(t.tint)
                .border(1.0, t.accent.alpha(0.45))
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(icon(&icons::SPARKLES, 14.0).color(t.accent_soft))
                                .child(
                                    text("Welcome to Meeting Mode")
                                        .font(font(13.0, 650.0))
                                        .color(t.text),
                                ),
                        )
                        .child(
                            icon_button(
                                t,
                                "mtg-welcome-dismiss",
                                "Dismiss welcome tip",
                                &icons::X,
                                t.muted,
                                22.0,
                            )
                            .on_press(|s: &mut AppState| {
                                s.mtg_deep.welcome_dismissed = true;
                                s.dispatch_patch_settings(UiAppSettingsPatch {
                                    meeting_mode_intro_seen: Some(true),
                                    ..Default::default()
                                });
                            }),
                        ),
                )
                .child(
                    text("Records your mic + system audio locally with live captions, speaker labels, screenshots, and post-meeting AI notes.")
                        .font(font(11.8, 430.0).lh(17.0))
                        .color(t.body)
                        .wrap()
                        .w_full(),
                ),
        );
    }
    if s.settings.selected_backend == "remote" && !s.settings.remote_connected {
        column = column.child(
            row()
                .key("mtg-remote-notice")
                .w_full()
                .padding(10.0)
                .gap(8.0)
                .center_y()
                .radius(10.0)
                .fill(t.amber_wash)
                .border(1.0, t.amber.alpha(0.5))
                .child(icon(&icons::WARNING, 14.0).color(t.amber_text))
                .child(
                    text("Paired Remote Engine is offline — Meeting Mode needs a connected host or local speech model.")
                        .font(font(11.5, 500.0))
                        .color(t.amber_text)
                        .wrap()
                        .grow(1.0),
                ),
        );
    }
    if let Some(banner) = recovery_banner(s, t) {
        column = column.child(banner);
    }
    column.child(controls_card(s, t)).child(archive_card(s, t))
}

fn start_meeting_now(s: &mut AppState, tx: &mut Tx) {
    if !s.settings.meeting_setup_complete && s.backend.is_some() {
        s.mtg_deep.setup.reset_for_open(MeetingSetupMode::Start);
        if let Some(b) = s.backend.clone() {
            b.open_meeting_setup(MeetingSetupMode::Start);
        }
        return;
    }
    let title = s.meeting_title_input.text.trim().to_string();
    let title = if title.is_empty() {
        "Team Meeting".to_string()
    } else {
        title
    };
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
fn load_demo_meeting(s: &mut AppState, tx: &mut Tx) {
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

fn controls_card(s: &AppState, t: &Theme) -> El {
    let live = s.meeting_recording;
    let paused = s.meeting_paused;
    let busy = s.meeting_busy;
    let finishing_blocks_start = s
        .mtg_deep
        .finishing
        .as_ref()
        .is_some_and(|f| !f.background_available);
    let sharing = s
        .server_statuses
        .as_ref()
        .is_some_and(|st| st.meeting_dashboard.running);

    let mut c = card(t).key("mtg-controls-card").gap(11.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(
                row()
                    .gap(7.0)
                    .center_y()
                    .child(text("Meeting Mode").font(font(16.5, 650.0)).color(t.text))
                    .child(badge("Beta", t.accent_soft, t.tint)),
            )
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

    if !live || s.mtg_deep.finishing.is_some() {
        c = c.child(
            row()
                .key("meeting-start-btn")
                .role("button")
                .label("Start Meeting")
                .focusable(true)
                .w_full()
                .h(46.0)
                .gap(9.0)
                .center()
                .radius(12.0)
                .continuous_corners()
                .fill(if busy || finishing_blocks_start {
                    t.green.alpha(0.55)
                } else {
                    t.green
                })
                .hover_brightness(1.06)
                .press_scale(0.98)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if s.meeting_busy || finishing_blocks_start {
                        return;
                    }
                    start_meeting_now(s, tx);
                })
                .child(icon(&icons::USERS, 18.0).color(Color::WHITE))
                .child(
                    text(if busy { "Starting…" } else { "Start Meeting" })
                        .font(font(14.5, 650.0))
                        .color(Color::WHITE),
                ),
        );
        if s.settings.developer_mode && !busy && !finishing_blocks_start {
            c = c.child(
                pill_button(
                    t,
                    "meeting-load-demo",
                    "Load demo meeting",
                    Some(&icons::BUG),
                    false,
                )
                .on_press(load_demo_meeting),
            );
        }
    } else {
        let active_id = s
            .active_meeting_id
            .clone()
            .or_else(|| s.selected_meeting.as_ref().map(|m| m.id.clone()))
            .unwrap_or_default();
        let pause_id = active_id.clone();
        let end_id = active_id.clone();
        let dash_id = active_id.clone();
        let guest_id = active_id;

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
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if let Some(b) = s.backend.clone() {
                                let title = s.mtg_deep.live_title_input.text.trim().to_string();
                                let title = if !title.is_empty() {
                                    title
                                } else {
                                    s.selected_meeting
                                        .as_ref()
                                        .map(|m| m.title.clone())
                                        .unwrap_or_else(|| "Meeting".to_string())
                                };
                                s.meeting_busy = true;
                                s.mtg_deep.finishing = Some(FinishingMeetingState {
                                    id: end_id.clone(),
                                    title,
                                    background_available: false,
                                    finalization: None,
                                });
                                b.end_meeting(end_id.clone());
                            } else {
                                s.meeting_recording = false;
                                s.meeting_paused = false;
                                s.toast("Ended demo meeting", ToastTone::Success, tx);
                            }
                        }),
                ),
        );

        if sharing {
            c = c.child(
                row()
                    .w_full()
                    .gap(6.0)
                    .child(
                        pill_button(
                            t,
                            "meeting-open-dash-live",
                            "Open dashboard",
                            Some(&icons::EXTERNAL_LINK),
                            false,
                        )
                        .grow(1.0)
                        .on_press(move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.open_meeting_dashboard(dash_id.clone());
                            }
                        }),
                    )
                    .child(
                        pill_button(
                            t,
                            "meeting-copy-guest-live",
                            "Guest link",
                            Some(&icons::COPY),
                            false,
                        )
                        .on_press(move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.copy_meeting_guest_link(guest_id.clone());
                            }
                        }),
                    ),
            );
        }
    }

    // Dashboard access toggle ("Just me" vs "Share in browser")
    c = c.child(
        col()
            .w_full()
            .gap(5.0)
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .child(
                        pill_button(t, "mtg-acc-private", "Just me", None, !sharing)
                            .grow(1.0)
                            .on_press(move |s: &mut AppState| {
                                if sharing && let Some(b) = s.backend.clone() {
                                    b.set_server_enabled("meeting_dashboard".to_string(), false);
                                }
                            }),
                    )
                    .child(
                        pill_button(t, "mtg-acc-browser", "Share in browser", None, sharing)
                            .grow(1.0)
                            .on_press(move |s: &mut AppState| {
                                if !sharing && let Some(b) = s.backend.clone() {
                                    b.set_server_enabled("meeting_dashboard".to_string(), true);
                                }
                            }),
                    ),
            )
            .child(
                text(if sharing {
                    if s.settings.meeting_dashboard_bind == "lan" {
                        "Dashboard available on the local network."
                    } else {
                        "Dashboard on this computer only."
                    }
                } else {
                    "Private in this app. Dashboard server is off."
                })
                .font(font(11.2, 420.0))
                .color(t.faint),
            ),
    );

    // Idle microphone selector + system loopback switch
    if !live || s.mtg_deep.finishing.is_some() {
        let mic_name = s
            .settings
            .audio_input_device_id
            .as_deref()
            .and_then(|id| s.devices.iter().find(|d| d.id == id))
            .map(|d| d.name.clone())
            .unwrap_or_else(|| "System Default".to_string());

        c = c
            .child(
                row()
                    .key("mtg-mic-picker")
                    .role("button")
                    .focusable(true)
                    .w_full()
                    .h(34.0)
                    .px(10.0)
                    .gap(8.0)
                    .center_y()
                    .justify_between()
                    .radius(9.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .hover_fill(t.hover)
                    .on_press(|s: &mut AppState| {
                        s.open_menu(DropdownMenu::MeetingMic, "mtg-mic-picker")
                    })
                    .child(
                        row()
                            .gap(7.0)
                            .center_y()
                            .grow(1.0)
                            .min_w(0.0)
                            .child(icon(&icons::MIC, 13.0).color(t.icon_blue))
                            .child(
                                text(mic_name)
                                    .font(font(12.2, 500.0))
                                    .color(t.text)
                                    .truncate(),
                            ),
                    )
                    .child(icon(&icons::CHEVRON_DOWN, 13.0).color(t.muted)),
            )
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(icon(&icons::VOLUME, 13.0).color(t.muted))
                            .child(
                                text("System audio loopback")
                                    .font(font(12.5, 500.0))
                                    .color(t.text),
                            ),
                    )
                    .child(switch(
                        t,
                        "mtg-sys-loopback-sw",
                        "Capture system audio loopback",
                        s.mtg_deep.capture_system_audio,
                        |s, _| s.mtg_deep.capture_system_audio = !s.mtg_deep.capture_system_audio,
                    )),
            );
    }

    c = c.child(divider(t));

    // Background processing notification link
    let bg_meetings: Vec<&UiMeetingSummary> = s
        .meetings
        .iter()
        .filter(|m| {
            m.status == "processing"
                && s.mtg_deep.finishing.as_ref().map(|f| f.id.as_str()) != Some(m.id.as_str())
        })
        .collect();
    if let Some(first_bg) = bg_meetings.first()
        && !live
    {
        let bg_id = first_bg.id.clone();
        let bg_title = first_bg.title.clone();
        let bg_avail = first_bg.background_available;
        c = c.child(
            pill_button(
                t,
                "mtg-view-bg-progress",
                format!("View background progress ({})", bg_meetings.len()),
                Some(&icons::CLOCK),
                false,
            )
            .w_full()
            .on_press(move |s: &mut AppState| {
                s.mtg_deep.background_dismissed.remove(&bg_id);
                s.mtg_deep.finishing = Some(FinishingMeetingState {
                    id: bg_id.clone(),
                    title: bg_title.clone(),
                    background_available: bg_avail,
                    finalization: None,
                });
                s.select_meeting(bg_id.clone());
            }),
        );
    }

    // Note taker selection (idle) OR live AI insights toggle + Agent Card (live)
    if live && s.mtg_deep.finishing.is_none() {
        let active_id = s.active_meeting_id.clone().unwrap_or_default();
        let ins_on = s.mtg_deep.live_insights_on;
        c = c
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(text("AI insights").font(font(13.0, 560.0)).color(t.text))
                    .child(switch(
                        t,
                        "mtg-live-ins-sw",
                        "Enable AI insights for this meeting",
                        ins_on,
                        move |s, _| {
                            let next = !s.mtg_deep.live_insights_on;
                            if let Some(b) = s.backend.clone() {
                                b.set_meeting_insights_enabled(active_id.clone(), next);
                            } else {
                                s.mtg_deep.live_insights_on = next;
                            }
                        },
                    )),
            )
            .child(agent_card(s, t, false));
    } else {
        let note_row = |key: &'static str,
                        choice: NoteTakerChoice,
                        title: &'static str,
                        desc: &'static str| {
            let on = s.mtg_deep.note_taker == choice;
            row()
                .key(key)
                .role("radio")
                .checked(on)
                .focusable(true)
                .w_full()
                .padding(9.0)
                .gap(8.0)
                .center_y()
                .justify_between()
                .radius(9.0)
                .fill(if on { t.tint } else { t.field })
                .border(1.0, if on { t.accent.alpha(0.55) } else { t.border })
                .on_press(move |s: &mut AppState| s.mtg_deep.note_taker = choice)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text(title).font(font(12.5, 600.0)).color(t.text))
                        .child(
                            text(desc)
                                .font(font(11.2, 420.0))
                                .color(t.muted)
                                .wrap()
                                .w_full(),
                        ),
                )
                .child(badge(
                    if on { "On" } else { "Off" },
                    if on { t.accent_soft } else { t.faint },
                    if on { t.surface } else { t.field },
                ))
        };

        c = c
            .child(section_label(t, "WHO TAKES NOTES?"))
            .child(note_row(
                "mtg-nt-none",
                NoteTakerChoice::None,
                "No one",
                "Recording and transcript only.",
            ))
            .child(note_row(
                "mtg-nt-builtin",
                NoteTakerChoice::BuiltIn,
                "RustyWhisper",
                "Live notes and final report, with your approval.",
            ))
            .child(agent_card(s, t, true));
    }

    // Collapsible Title & Meeting Brief drawer (idle)
    if !live || s.mtg_deep.finishing.is_some() {
        let open = s.mtg_deep.brief_open;
        c = c.child(
            row()
                .key("mtg-brief-toggle")
                .role("button")
                .focusable(true)
                .w_full()
                .px(10.0)
                .py(7.0)
                .center_y()
                .justify_between()
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .hover_fill(t.hover)
                .on_press(|s: &mut AppState| s.mtg_deep.brief_open = !s.mtg_deep.brief_open)
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            icon(
                                if open {
                                    &icons::CHEVRON_DOWN
                                } else {
                                    &icons::PLUS
                                },
                                13.0,
                            )
                            .color(t.muted),
                        )
                        .child(
                            text("Add title & meeting brief")
                                .font(font(12.2, 550.0))
                                .color(t.text),
                        ),
                )
                .child(text("Optional").font(font(11.0, 440.0)).color(t.faint)),
        );
        if open {
            c = c
                .child(single_line_input(
                    t,
                    "meeting-title-input",
                    "Meeting title (optional)…",
                    &s.meeting_title_input,
                    |s| &mut s.meeting_title_input,
                ))
                .child(
                    el().w_full()
                        .h(74.0)
                        .padding(10.0)
                        .radius(9.0)
                        .fill(t.field)
                        .border(1.0, t.border)
                        .child(
                            text_input(&s.mtg_deep.meeting_brief_input, font(12.5, 420.0).lh(18.0))
                                .key("meeting-brief-input")
                                .label("Meeting brief")
                                .w_full()
                                .color(t.text)
                                .placeholder("Goals, agenda, or context for AI notes…", t.faint)
                                .on_edit(|s: &mut AppState| &mut s.mtg_deep.meeting_brief_input),
                        ),
                );
        }
    }

    // Footer: Meeting Setup + Recovery check + Settings shortcut
    c.child(divider(t)).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .gap(6.0)
            .child(
                pill_button(
                    t,
                    "mtg-open-setup-wizard",
                    "Meeting setup",
                    Some(&icons::SLIDERS_HORIZONTAL),
                    false,
                )
                .opacity(if live || busy || finishing_blocks_start {
                    0.5
                } else {
                    1.0
                })
                .on_press(move |s: &mut AppState| {
                    if live || s.meeting_busy || finishing_blocks_start {
                        return;
                    }
                    s.mtg_deep.setup.reset_for_open(MeetingSetupMode::Review);
                    if let Some(b) = s.backend.clone() {
                        b.open_meeting_setup(MeetingSetupMode::Review);
                    } else {
                        s.mtg_deep.setup.phase = crate::state_meeting::MeetingSetupPhase::Idle;
                    }
                }),
            )
            .child(
                row()
                    .gap(4.0)
                    .center_y()
                    .child(
                        icon_button(
                            t,
                            "mtg-test-conn-btn",
                            if s.mtg_deep.connection_testing {
                                "Testing meeting AI connection…"
                            } else {
                                "Test meeting AI / host connection"
                            },
                            &icons::WIFI,
                            if s.mtg_deep.connection_testing {
                                t.accent_soft
                            } else {
                                t.muted
                            },
                            28.0,
                        )
                        .on_press(|s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                s.mtg_deep.connection_testing = true;
                                b.test_meeting_connection();
                            }
                        }),
                    )
                    .child(
                        icon_button(
                            t,
                            "mtg-check-recovery-btn",
                            "Scan for interrupted meetings",
                            &icons::HISTORY,
                            t.muted,
                            28.0,
                        )
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            if let Some(b) = s.backend.clone() {
                                s.mtg_deep.recovery.scanning = true;
                                b.list_recoverable_meetings();
                                s.toast("Scanning for interrupted meetings…", ToastTone::Info, tx);
                            }
                        }),
                    )
                    .child(
                        icon_button(
                            t,
                            "mtg-open-settings-btn",
                            "Meeting settings",
                            &icons::EXTERNAL_LINK,
                            t.muted,
                            28.0,
                        )
                        .on_press(|s: &mut AppState| {
                            crate::pages::settings::open_group(
                                s,
                                SettingsGroup::MeetingsWalkthrough,
                            );
                        }),
                    ),
            ),
    )
}

fn archive_card(s: &AppState, t: &Theme) -> El {
    let local_completed_ids: Vec<String> = s
        .meetings
        .iter()
        .filter(|m| m.status == "completed" && m.origin_device_id.is_none())
        .map(|m| m.id.clone())
        .collect();

    let mut archive_actions = row().gap(4.0).center_y();
    if !local_completed_ids.is_empty() {
        archive_actions = archive_actions
            .child(
                pill_button(
                    t,
                    "mtg-archive-export-btn",
                    "Export ZIP",
                    Some(&icons::DOWNLOAD),
                    false,
                )
                .h(26.0)
                .px(8.0)
                .on_press(move |s: &mut AppState| {
                    s.mtg_deep.archive_export.selected_ids =
                        local_completed_ids.iter().cloned().collect();
                    s.mtg_deep.archive_export.saved_path = None;
                    s.mtg_deep.archive_export.error = None;
                    s.mtg_deep.archive_export.open = true;
                }),
            )
            .child(
                icon_button(
                    t,
                    "mtg-clear-past-btn",
                    "Clear all past meetings",
                    &icons::TRASH,
                    t.muted,
                    26.0,
                )
                .on_press(|s: &mut AppState| {
                    s.confirm_dialog = Some(ConfirmDialogState {
                        title: "Clear all past meetings?".into(),
                        message: "This permanently removes all completed local meetings, transcripts, and recordings from this computer.".into(),
                        confirm_label: "Clear Past Meetings".into(),
                        danger: true,
                        action: ConfirmAction::ClearPastMeetings,
                    });
                }),
            );
    }

    let mut c = card(t).key("mtg-archive-card").gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .gap(6.0)
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(section_label(t, "Past meetings"))
                    .child(badge(format!("{}", s.meetings.len()), t.muted, t.field)),
            )
            .child(archive_actions),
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
    let title_clone = m.title.clone();
    let status_clone = m.status.clone();
    let bg_avail = m.background_available;
    let selected = s.selected_meeting.as_ref().is_some_and(|d| d.id == m.id);

    let (pill_lbl, pill_fg, pill_bg) = if m.status == "processing" {
        ("Processing", t.amber_text, t.amber_wash)
    } else if m.status == "needs_recovery" {
        ("Recover", t.amber_text, t.amber_wash)
    } else if matches!(
        m.finalization_status.as_deref(),
        Some("failed" | "incomplete")
    ) {
        ("Incomplete", t.amber_text, t.amber_wash)
    } else if m.has_insights {
        ("Ready", t.green_text, t.green_wash)
    } else {
        ("Transcript", t.muted, t.field)
    };

    col()
        .key(format!("meeting-row-{id}"))
        .role("button")
        .label(format!("Open meeting {}", m.title))
        .focusable(true)
        .w_full()
        .padding(10.0)
        .gap(5.0)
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
            if status_clone == "processing" {
                s.mtg_deep.background_dismissed.remove(&id);
                s.mtg_deep.finishing = Some(FinishingMeetingState {
                    id: id.clone(),
                    title: title_clone.clone(),
                    background_available: bg_avail,
                    finalization: None,
                });
                s.select_meeting(id.clone());
                return;
            }
            if status_clone == "needs_recovery"
                && s.mtg_deep.recovery.meetings.iter().any(|r| r.id == id)
            {
                s.mtg_deep.recovery.modal_open = true;
                return;
            }
            s.select_meeting(id.clone());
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
                .child(badge(pill_lbl, pill_fg, pill_bg)),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(6.0)
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(if let Some(r) = &m.reference {
                            ref_chip(s, t, &format!("mtg-row-{}", m.id), r)
                        } else {
                            el()
                        })
                        .child(
                            text(format!(
                                "{} · {} spk · {} words",
                                short_timestamp(&m.started_at),
                                m.speaker_count,
                                m.word_count
                            ))
                            .font(font(11.2, 400.0))
                            .color(t.faint),
                        ),
                )
                .child(
                    text(fmt_clock(m.duration_sec.max(0) as u64))
                        .font(font(11.0, 500.0))
                        .color(t.muted),
                ),
        )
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
        return live_stage_pane(s, t);
    }

    if let Some(detail) = &s.selected_meeting {
        return reader_pane(s, t, detail);
    }

    idle_empty_stage(s, t)
}

fn idle_empty_stage(s: &AppState, t: &Theme) -> El {
    let step_item = |num: &'static str, title: &'static str, desc: &'static str| {
        row()
            .key(format!("mtg-idle-step-{num}"))
            .w_full()
            .gap(12.0)
            .center_y()
            .padding(12.0)
            .radius(10.0)
            .fill(t.surface)
            .border(1.0, t.border)
            .child(
                el().size(28.0, 28.0)
                    .radius(14.0)
                    .center()
                    .fill(t.tint)
                    .child(text(num).font(font(13.0, 700.0)).color(t.accent_soft)),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(title).font(font(13.5, 620.0)).color(t.text))
                    .child(
                        text(desc)
                            .font(font(12.0, 420.0))
                            .color(t.muted)
                            .wrap()
                            .w_full(),
                    ),
            )
    };

    let mut content = col()
        .w_full()
        .padding(28.0)
        .gap(14.0)
        .child(heading(t, "No meeting running"))
        .child(
            text("Capture your microphone and system audio locally. Follow the live transcript and notes here, or choose Share in browser to open the dashboard.")
                .font(font(13.0, 430.0).lh(19.5))
                .color(t.muted)
                .wrap()
                .w_full(),
        )
        .child(step_item(
            "1",
            "Start and talk",
            "Press Start Meeting when the call begins.",
        ))
        .child(step_item(
            "2",
            "Follow along",
            "Read the live transcript, snap screenshots, or add timestamped notes as you go.",
        ))
        .child(step_item(
            "3",
            "Find it later",
            "Transcripts, audio, and screenshots stay in Past Meetings with full export and Q&A.",
        ));

    if !s.meetings.is_empty() {
        content = content
            .child(divider(t))
            .child(section_label(t, "Recent meetings"));
        for m in s.meetings.iter().take(3) {
            content = content.child(meeting_list_row(s, t, m));
        }
    }

    panel(t)
        .key("meeting-idle-panel")
        .child(scroll_area("meeting-idle-scroll", content))
}

// -----------------------------------------------------------------------------
// Live / Paused Meeting Stage
// -----------------------------------------------------------------------------

fn live_stage_pane(s: &AppState, t: &Theme) -> El {
    let paused = s.meeting_paused;
    let active_id = s
        .active_meeting_id
        .clone()
        .or_else(|| s.selected_meeting.as_ref().map(|m| m.id.clone()))
        .unwrap_or_else(|| "live".to_string());
    let detail = s.selected_meeting.as_ref().filter(|d| d.id == active_id);

    let mic_lvl = if paused
        || s.mtg_deep
            .live_capture_status
            .as_ref()
            .is_some_and(|c| !c.mic_receiving)
    {
        0.0
    } else {
        s.mtg_deep.live_mic_level
    };
    let sys_lvl = if paused
        || !s.mtg_deep.capture_system_audio
        || s.mtg_deep
            .live_capture_status
            .as_ref()
            .is_some_and(|c| !c.loopback_receiving)
    {
        0.0
    } else {
        s.mtg_deep.live_loopback_level
    };

    let save_title_id = active_id.clone();
    let note_id = active_id.clone();
    let ask_id = active_id.clone();

    let mut onair = card(t)
        .key("mtg-live-onair")
        .gap(12.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(10.0)
                .child(
                    row()
                        .gap(10.0)
                        .center_y()
                        .child(badge(
                            if paused { "Paused" } else { "Recording" },
                            if paused { t.amber_text } else { t.red_text },
                            if paused { t.amber_wash } else { t.red_wash },
                        ))
                        .child(
                            text(fmt_clock(
                                detail
                                    .map(|d| d.duration_sec.max(0) as u64)
                                    .unwrap_or(s.meeting_elapsed_secs)
                                    .max(s.meeting_elapsed_secs),
                            ))
                            .font(font(20.0, 700.0))
                            .color(t.text),
                        ),
                )
                .child(badge(
                    if s.mtg_deep.live_insights_on {
                        "AI insights on"
                    } else {
                        "Transcript only"
                    },
                    if s.mtg_deep.live_insights_on {
                        t.green_text
                    } else {
                        t.muted
                    },
                    if s.mtg_deep.live_insights_on {
                        t.green_wash
                    } else {
                        t.field
                    },
                )),
        )
        .child({
            let submit_title_id = save_title_id.clone();
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input_submit(
                        t,
                        "mtg-live-title-in",
                        "Meeting title… (Enter to save)",
                        &s.mtg_deep.live_title_input,
                        |s| &mut s.mtg_deep.live_title_input,
                        move |s: &mut AppState, _tx: &mut Tx| {
                            let val = s.mtg_deep.live_title_input.text.trim().to_string();
                            if !val.is_empty()
                                && let Some(b) = s.backend.clone()
                            {
                                b.update_meeting(
                                    submit_title_id.clone(),
                                    MeetingUpdatePatch {
                                        title: Some(val),
                                        ..Default::default()
                                    },
                                );
                            }
                        },
                    )
                    .grow(1.0),
                )
                .child(
                    pill_button(
                        t,
                        "mtg-live-title-sv",
                        "Save title",
                        Some(&icons::SAVE),
                        false,
                    )
                    .on_press(move |s: &mut AppState| {
                        let val = s.mtg_deep.live_title_input.text.trim().to_string();
                        if !val.is_empty()
                            && let Some(b) = s.backend.clone()
                        {
                            b.update_meeting(
                                save_title_id.clone(),
                                MeetingUpdatePatch {
                                    title: Some(val),
                                    ..Default::default()
                                },
                            );
                        }
                    }),
                )
        })
        .child(
            row()
                .w_full()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(4.0)
                        .child(text("Microphone").font(font(11.2, 560.0)).color(t.muted))
                        .child(segmented_audio_meter(
                            t,
                            "mtg-live-mic-bar",
                            mic_lvl,
                            t.green,
                        )),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            text(if s.mtg_deep.capture_system_audio {
                                "System audio"
                            } else {
                                "System audio (Off)"
                            })
                            .font(font(11.2, 560.0))
                            .color(t.muted),
                        )
                        .child(segmented_audio_meter(
                            t,
                            "mtg-live-sys-bar",
                            sys_lvl,
                            t.accent,
                        )),
                ),
        )
        .child(screenshots_strip(s, t, &active_id, true, paused));

    if let Some(msg) = &s.mtg_deep.live_note_taker_message {
        onair = onair.child(
            text(msg.clone())
                .font(font(12.0, 480.0))
                .color(t.accent_soft)
                .wrap()
                .w_full(),
        );
    }
    if !paused
        && let Some(cap) = &s.mtg_deep.live_capture_status
        && !cap.message.trim().is_empty()
    {
        onair = onair.child(
            text(cap.message.clone())
                .font(font(12.0, 480.0))
                .color(t.amber_text)
                .wrap()
                .w_full(),
        );
    }

    let tab = s.mtg_deep.live_workspace_tab;
    let tabs = row()
        .w_full()
        .gap(8.0)
        .child(
            pill_button(t, "mtg-live-tab-0", "Live Transcript", None, tab == 0)
                .on_press(|s: &mut AppState| s.mtg_deep.live_workspace_tab = 0),
        )
        .child(
            pill_button(t, "mtg-live-tab-1", "Live Notes", None, tab == 1)
                .on_press(|s: &mut AppState| s.mtg_deep.live_workspace_tab = 1),
        )
        .child(
            pill_button(t, "mtg-live-tab-2", "Ask Question", None, tab == 2)
                .on_press(|s: &mut AppState| s.mtg_deep.live_workspace_tab = 2),
        );

    let ws_body = match tab {
        0 => {
            let mut tr = col().w_full().gap(8.0);
            if let Some(d) = detail {
                for (idx, seg) in d.segments.iter().enumerate() {
                    let tone = parse_hex_color(&seg.speaker_color, speaker_tone(t, idx));
                    tr = tr.child(
                        col()
                            .key(format!("live-seg-{}", seg.id))
                            .w_full()
                            .padding(10.0)
                            .gap(4.0)
                            .radius(10.0)
                            .fill(t.surface)
                            .border(1.0, t.border)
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
                                            .font(font(11.2, 440.0))
                                            .color(t.faint),
                                    ),
                            )
                            .child(
                                text(seg.text.clone())
                                    .font(font(13.5, 430.0).lh(20.0))
                                    .color(t.text)
                                    .wrap()
                                    .w_full(),
                            ),
                    );
                }
            }
            for cap in &s.mtg_deep.live_captions {
                tr = tr.child(
                    col()
                        .key(format!("live-cap-{}", cap.channel))
                        .w_full()
                        .padding(10.0)
                        .gap(4.0)
                        .radius(10.0)
                        .fill(t.tint)
                        .border(1.0, t.accent.alpha(0.45))
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(
                                    text(if cap.channel == "mic" { "Me" } else { "Others" })
                                        .font(font(12.5, 620.0))
                                        .color(t.accent_soft),
                                )
                                .child(badge("Live caption", t.accent_soft, t.surface)),
                        )
                        .child(
                            text(cap.text.clone())
                                .font(font(13.5, 430.0).lh(20.0))
                                .color(t.text)
                                .wrap()
                                .w_full(),
                        ),
                );
            }
            if detail.is_none_or(|d| d.segments.is_empty()) && s.mtg_deep.live_captions.is_empty() {
                tr = tr.child(
                    text(if paused {
                        "Recording paused."
                    } else {
                        "Listening… The transcript will appear here as people speak."
                    })
                    .font(font(13.0, 440.0))
                    .color(t.muted),
                );
            }
            tr
        }
        1 => {
            let notes_txt = detail
                .map(|d| {
                    if !d.notes_markdown.trim().is_empty() {
                        d.notes_markdown.clone()
                    } else if !d.captured_notes_markdown.trim().is_empty() {
                        d.captured_notes_markdown.clone()
                    } else {
                        d.summary_markdown.clone()
                    }
                })
                .unwrap_or_default();
            col()
                .w_full()
                .gap(10.0)
                .child(
                    el().w_full()
                        .padding(12.0)
                        .radius(10.0)
                        .fill(t.field)
                        .border(1.0, t.border)
                        .child(if notes_txt.trim().is_empty() {
                            text("No live notes yet. Jot a timestamped note below.")
                                .font(font(13.5, 430.0).lh(20.0))
                                .color(t.muted)
                                .wrap()
                                .w_full()
                        } else {
                            markdown_view(t, format!("mtg-live-notes-md-{active_id}"), &notes_txt)
                        }),
                )
                .child(
                    row()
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
                            pill_button(t, "mtg-live-note-add", "Add", Some(&icons::PLUS), true)
                                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                    let note = s.mtg_deep.live_note_input.text.trim().to_string();
                                    if note.is_empty() {
                                        return;
                                    }
                                    if let Some(b) = s.backend.clone() {
                                        b.add_live_meeting_note(note_id.clone(), note);
                                    } else {
                                        s.mtg_deep.live_note_input = TextEdit::new("");
                                        s.toast("Added note (demo)", ToastTone::Success, tx);
                                    }
                                }),
                        ),
                )
        }
        _ => live_qa_block(s, t, &ask_id),
    };

    panel(t).key("meeting-live-panel").child(scroll_area(
        "meeting-live-scroll",
        col()
            .w_full()
            .padding(20.0)
            .gap(14.0)
            .child(onair)
            .child(tabs)
            .child(ws_body),
    ))
}

fn segmented_audio_meter(t: &Theme, key: &'static str, level: f32, base_color: Color) -> El {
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

fn live_qa_block(s: &AppState, t: &Theme, meeting_id: &str) -> El {
    let ask_id = meeting_id.to_string();
    let ask_submit_id = meeting_id.to_string();
    let busy = s.mtg_deep.qa_busy;
    let mut box_col = col().w_full().gap(10.0).child(
        row()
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
    let id = detail.id.clone();
    let read_only = detail.origin_device_name.is_some();
    let title_for_edit = detail.title.clone();
    let id_title_sv = id.clone();
    let id_dash = id.clone();
    let id_folder = id.clone();
    let id_del = id.clone();
    let id_play = id.clone();
    let id_json = id.clone();

    let title_block = if s.mtg_deep.inline_title_editing && !read_only {
        let id_title_submit = id_title_sv.clone();
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(
                single_line_input_submit(
                    t,
                    "mtg-inline-title-in",
                    "Meeting title…",
                    &s.mtg_deep.inline_title_draft,
                    |s| &mut s.mtg_deep.inline_title_draft,
                    move |s: &mut AppState, _tx: &mut Tx| {
                        let next = s.mtg_deep.inline_title_draft.text.trim().to_string();
                        s.mtg_deep.inline_title_editing = false;
                        if !next.is_empty() {
                            if let Some(b) = s.backend.clone() {
                                b.update_meeting(
                                    id_title_submit.clone(),
                                    MeetingUpdatePatch {
                                        title: Some(next),
                                        ..Default::default()
                                    },
                                );
                            } else if let Some(sel) = &mut s.selected_meeting {
                                sel.title = next;
                            }
                        }
                    },
                )
                .grow(1.0),
            )
            .child(
                pill_button(t, "mtg-inline-title-sv", "Save", Some(&icons::CHECK), true).on_press(
                    move |s: &mut AppState| {
                        let next = s.mtg_deep.inline_title_draft.text.trim().to_string();
                        s.mtg_deep.inline_title_editing = false;
                        if !next.is_empty() {
                            if let Some(b) = s.backend.clone() {
                                b.update_meeting(
                                    id_title_sv.clone(),
                                    MeetingUpdatePatch {
                                        title: Some(next),
                                        ..Default::default()
                                    },
                                );
                            } else if let Some(sel) = &mut s.selected_meeting {
                                sel.title = next;
                            }
                        }
                    },
                ),
            )
            .child(
                icon_button(t, "mtg-inline-title-x", "Cancel", &icons::X, t.muted, 28.0)
                    .on_press(|s: &mut AppState| s.mtg_deep.inline_title_editing = false),
            )
    } else {
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                heading(
                    t,
                    if detail.title.is_empty() {
                        "Meeting"
                    } else {
                        &detail.title
                    },
                )
                .truncate(),
            )
            .child(if let Some(r) = &detail.reference {
                ref_chip(s, t, "mtg-hdr", r)
            } else {
                el()
            })
            .child(if !read_only {
                icon_button(
                    t,
                    "mtg-rename-title-btn",
                    "Rename meeting",
                    &icons::EDIT,
                    t.muted,
                    26.0,
                )
                .on_press(move |s: &mut AppState| {
                    s.mtg_deep.inline_title_draft = TextEdit::new(&title_for_edit);
                    s.mtg_deep.inline_title_editing = true;
                })
            } else {
                el()
            })
    };

    // Reader Save buttons (MD, DOCX, PDF, TXT, HTML + JSON)
    let md_title = detail.title.clone();
    let md_content = build_reader_markdown(detail);
    let docx_title = detail.title.clone();
    let docx_content = md_content.clone();
    let pdf_title = detail.title.clone();
    let pdf_content = md_content.clone();
    let txt_title = detail.title.clone();
    let txt_content = build_reader_txt(detail);
    let html_title = detail.title.clone();
    let html_content = build_reader_html(detail);

    let mut header_actions = row().w_full().gap(6.0).flex_wrap().center_y();
    if !read_only {
        header_actions = header_actions
            .child(
                pill_button(t, "mtg-ed-edit", "Edit", Some(&icons::EDIT), false).on_press(
                    |s: &mut AppState| {
                        if let Some(det) = s.selected_meeting.as_ref() {
                            s.mtg_deep.reader_editor =
                                Some(MeetingReaderEditorState::open(det, ReaderEditorMode::Edit));
                        }
                    },
                ),
            )
            .child(
                pill_button(
                    t,
                    "mtg-ed-agent",
                    "Agent Notes",
                    Some(&icons::NOTEBOOK),
                    detail.agent_annotation.is_some(),
                )
                .on_press(|s: &mut AppState| {
                    if let Some(det) = s.selected_meeting.as_ref() {
                        s.mtg_deep.reader_editor =
                            Some(MeetingReaderEditorState::open(det, ReaderEditorMode::Agent));
                    }
                }),
            )
            .child(
                pill_button(
                    t,
                    "mtg-open-report",
                    "Dashboard",
                    Some(&icons::EXTERNAL_LINK),
                    false,
                )
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.open_meeting_dashboard(id_dash.clone());
                    }
                }),
            );
        if detail.has_audio || detail.has_recording_folder || detail.audio_path.is_some() {
            header_actions = header_actions.child(
                pill_button(t, "mtg-open-folder", "Folder", Some(&icons::FOLDER), false).on_press(
                    move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.open_meeting_folder(id_folder.clone());
                        }
                    },
                ),
            );
        }
    }

    if read_only && let Some(scope) = detail.origin_device_id.clone() {
        let co_id = id.clone();
        let co_busy = s.mtg_deep.checkout_busy;
        header_actions = header_actions.child(
            pill_button(
                t,
                "mtg-checkout-local",
                if co_busy {
                    "Copying…"
                } else {
                    "Copy to this Computer"
                },
                Some(&icons::DOWNLOAD),
                true,
            )
            .on_press(move |s: &mut AppState| {
                if s.mtg_deep.checkout_busy {
                    return;
                }
                if let Some(b) = s.backend.clone() {
                    s.mtg_deep.checkout_busy = true;
                    b.checkout_paired_meeting(scope.clone(), co_id.clone(), true, true);
                }
            }),
        );
    }

    let save_open = s.mtg_deep.reader_save_menu_open;
    header_actions = header_actions
        .child(
            pill_button(
                t,
                "mtg-save-menu-btn",
                if save_open { "Save ▴" } else { "Save ▾" },
                Some(&icons::DOWNLOAD),
                save_open,
            )
            .on_press(|s: &mut AppState| {
                s.mtg_deep.reader_save_menu_open = !s.mtg_deep.reader_save_menu_open;
            }),
        )
        .child(
            danger_button(t, "mtg-del", "Delete", Some(&icons::TRASH)).on_press(
                move |s: &mut AppState| {
                    s.mtg_deep.delete_confirm_id = Some(id_del.clone());
                },
            ),
        );

    let mut header = col()
        .w_full()
        .px(20.0)
        .py(14.0)
        .gap(10.0)
        .child(title_block)
        .child(
            text(format!(
                "{} · {} · {} speakers · {} words · {}",
                short_timestamp(&detail.started_at),
                fmt_clock(detail.duration_sec.max(0) as u64),
                detail.speaker_count,
                detail.word_count,
                detail.engine_label
            ))
            .wrap()
            .w_full()
            .font(font(12.0, 420.0))
            .color(t.muted),
        )
        .child(header_actions);

    if save_open {
        header = header.child(
            row()
                .key("mtg-save-format-tray")
                .w_full()
                .padding(8.0)
                .gap(6.0)
                .flex_wrap()
                .center_y()
                .radius(10.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(section_label(t, "Save as"))
                .child(
                    pill_button(t, "mtg-save-md", "Markdown", Some(&icons::DOWNLOAD), false)
                        .h(26.0)
                        .px(8.0)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.mtg_deep.reader_save_menu_open = false;
                            if let Some(b) = s.backend.clone() {
                                s.mtg_deep.reader_saving = true;
                                b.save_reader_document(
                                    md_title.clone(),
                                    ReaderFormat::Md,
                                    md_content.clone(),
                                );
                            } else {
                                s.copy_text("mtg-md-demo", md_content.clone(), tx);
                                s.toast("Copied Markdown (demo)", ToastTone::Success, tx);
                            }
                        }),
                )
                .child(
                    pill_button(
                        t,
                        "mtg-save-docx",
                        "Word (.docx)",
                        Some(&icons::FILE_TEXT),
                        false,
                    )
                    .h(26.0)
                    .px(8.0)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.mtg_deep.reader_save_menu_open = false;
                        if let Some(b) = s.backend.clone() {
                            s.mtg_deep.reader_saving = true;
                            b.save_reader_docx(docx_title.clone(), docx_content.clone());
                        } else {
                            s.toast("DOCX export requires live backend", ToastTone::Info, tx);
                        }
                    }),
                )
                .child(
                    pill_button(t, "mtg-save-pdf", "PDF", Some(&icons::FILE_TEXT), false)
                        .h(26.0)
                        .px(8.0)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.mtg_deep.reader_save_menu_open = false;
                            if let Some(b) = s.backend.clone() {
                                s.mtg_deep.reader_saving = true;
                                b.save_reader_document(
                                    pdf_title.clone(),
                                    ReaderFormat::Pdf,
                                    pdf_content.clone(),
                                );
                            } else {
                                s.toast("PDF export requires live backend", ToastTone::Info, tx);
                            }
                        }),
                )
                .child(
                    pill_button(t, "mtg-save-txt", "Plain Text", None, false)
                        .h(26.0)
                        .px(8.0)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.mtg_deep.reader_save_menu_open = false;
                            if let Some(b) = s.backend.clone() {
                                s.mtg_deep.reader_saving = true;
                                b.save_reader_document(
                                    txt_title.clone(),
                                    ReaderFormat::Txt,
                                    txt_content.clone(),
                                );
                            } else {
                                s.copy_text("mtg-txt-demo", txt_content.clone(), tx);
                                s.toast("Copied TXT (demo)", ToastTone::Success, tx);
                            }
                        }),
                )
                .child(
                    pill_button(t, "mtg-save-html", "HTML", None, false)
                        .h(26.0)
                        .px(8.0)
                        .on_press(move |s: &mut AppState| {
                            s.mtg_deep.reader_save_menu_open = false;
                            if let Some(b) = s.backend.clone() {
                                s.mtg_deep.reader_saving = true;
                                b.save_reader_document(
                                    html_title.clone(),
                                    ReaderFormat::Html,
                                    html_content.clone(),
                                );
                            }
                        }),
                )
                .child(
                    pill_button(t, "mtg-exp-json", "JSON", None, false)
                        .h(26.0)
                        .px(8.0)
                        .on_press(move |s: &mut AppState| {
                            s.mtg_deep.reader_save_menu_open = false;
                            if let Some(b) = s.backend.clone() {
                                b.export_meeting(id_json.clone(), "json".to_string());
                            }
                        }),
                ),
        );
    }

    // Inline Audio Player Bar (`crate::widgets::audio_player_bar` + `play_meeting_audio`)
    let playback_section = if let Some(path) = &detail.audio_path {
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
                        && s.mtg_deep.active_audio_meeting_id.as_deref() == Some(detail.id.as_str())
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
            )
    } else if detail.has_audio {
        let playing_this = s.playback.playing
            && s.mtg_deep.active_audio_meeting_id.as_deref() == Some(detail.id.as_str());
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
            )
    } else {
        el().key("mtg-no-audio-bar")
    };

    let tab_btn = |tab: MeetingReaderTab, label: String| {
        let on = s.meeting_tab == tab;
        pill_button(t, format!("mtg-tab-{tab:?}"), label, None, on)
            .on_press(move |s: &mut AppState| s.meeting_tab = tab)
    };
    let tabs = row()
        .w_full()
        .px(20.0)
        .py(10.0)
        .gap(8.0)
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

    panel(t)
        .key("meeting-reader-panel")
        .child(header)
        .child(divider(t))
        .child(playback_section)
        .child(divider(t))
        .child(tabs)
        .child(divider(t))
        .child(scroll_area("meeting-reader-scroll", scroll_content))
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

            let mut head = row().w_full().gap(8.0).center_y().justify_between().child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(if read_only {
                        text(seg.speaker.clone())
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
                                        let same = s.mtg_deep.active_audio_meeting_id.as_deref()
                                            == Some(seek_mid.as_str());
                                        b.play_meeting_audio_at(seek_mid.clone(), start_ms, same);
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
                        el().w_full()
                            .h(74.0)
                            .padding(10.0)
                            .radius(8.0)
                            .fill(t.field)
                            .border(1.0, t.border)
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
            .child(screenshots_strip(s, t, &detail.id, false, false)),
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
