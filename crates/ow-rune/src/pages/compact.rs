//! Compact Mode, laid out as in the Python app: a status line, Record / Stop / Cancel, and the
//! app's own buttons along the bottom.
//!
//! In a window made taller, the profile, the microphone and language, and the latest transcript
//! come in under the buttons.

use crate::app_models::WindowMode;
use crate::icons;
use crate::state::{AppState, DropdownMenu, OverlayPhase};
use crate::theme::{Theme, font};
use crate::widgets::{fmt_clock, icon_button, link_button, section_label};
use ow_app::controller::UiHistoryEntry;
use rune::{Color, El, ScrollSpec, Tx, col, el, icon, row, text};

/// From this height there is room for more than Record, Stop and Cancel.
const TALL: f32 = 430.0;

#[must_use]
pub fn view(s: &AppState, t: &Theme, height: f32) -> El {
    let tall = height >= TALL;
    let mut body = col()
        .w_full()
        .px(12.0)
        .py(18.0)
        .gap(14.0)
        .child(
            text(status_text(s))
                .key("compact-status")
                .font(font(14.0, 420.0).lh(19.0))
                .color(t.muted)
                .w_full()
                .align(rune::Align::Center),
        )
        .child(transport(s, t));
    if tall {
        body = body.child(profiles(s, t)).child(pickers(s, t));
        if s.is_busy_dictating() {
            body = body.child(live_words(s, t));
        } else if let Some(entry) = s.last_result.as_ref().or_else(|| s.history.first()) {
            body = body.child(latest_transcript(s, t, entry));
        }
    }

    col()
        .key("compact-view-root")
        .w_full()
        .h_full()
        .fill(t.bg)
        .child(
            col()
                .key("compact-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(if tall {
                    body
                } else {
                    body.min_h(height - 82.0).justify_center()
                }),
        )
        .child(footer(t))
}

fn status_text(s: &AppState) -> String {
    match s.overlay_phase {
        OverlayPhase::Recording if s.hands_free_active => {
            format!("Hands-free · {}", fmt_clock(s.recording_secs))
        }
        OverlayPhase::Recording => format!("Recording · {}", fmt_clock(s.recording_secs)),
        OverlayPhase::Transcribing => "Transcribing…".into(),
        OverlayPhase::Cleaning => "Cleaning up…".into(),
        OverlayPhase::Done => "Transcription ready".into(),
        OverlayPhase::Canceled => "Recording canceled".into(),
        OverlayPhase::Error => "Recording error".into(),
        OverlayPhase::Idle if s.mic_test_active => "Testing microphone…".into(),
        OverlayPhase::Idle => "Ready to record".into(),
    }
}

fn transport(s: &AppState, t: &Theme) -> El {
    let recording = s.overlay_phase == OverlayPhase::Recording;
    let idle = !s.is_busy_dictating();
    let hotkeys = s.settings.global_hotkeys_enabled;
    let tip = |what: &str, key: &str| {
        if hotkeys && !key.is_empty() {
            format!("{what} ({key})")
        } else {
            what.to_owned()
        }
    };
    let button = |key: &'static str, label: &'static str, active: bool, fill: Color| {
        el().key(key)
            .role("button")
            .label(label)
            .focusable(true)
            .grow(1.0)
            .min_w(0.0)
            .h(44.0)
            .center()
            .radius(8.0)
            .fill(if active { fill } else { t.surface })
            .border(1.0, if active { fill } else { t.border })
            .hover_brightness(if active { 1.08 } else { 1.0 })
            .focus_ring(2.0, 1.5, t.focus_ring_color())
            .child(
                text(label)
                    .font(font(14.0, 700.0).lh(19.0))
                    .color(if active { Color::WHITE } else { t.faint })
                    .a11y_hidden(),
            )
    };
    row()
        .key("compact-transport")
        .w_full()
        .gap(8.0)
        .child(
            button(
                "compact-record-btn",
                if recording { "Recording" } else { "Record" },
                idle,
                t.green,
            )
            .help(tip("Record", &s.settings.record_toggle_hotkey))
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if idle {
                    s.dispatch_toggle_dictation(tx);
                }
            }),
        )
        .child(
            button("compact-stop-btn", "Stop", recording, t.red)
                .help(tip("Stop and transcribe", &s.settings.record_toggle_hotkey))
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if recording {
                        s.dispatch_toggle_dictation(tx);
                    }
                }),
        )
        .child(
            button("compact-cancel-btn", "Cancel", recording, t.amber)
                .help(tip("Throw this recording away", &s.settings.cancel_hotkey))
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if recording {
                        s.dispatch_cancel_dictation(tx);
                    }
                }),
        )
}

fn footer(t: &Theme) -> El {
    let button = |key: &'static str, label: &'static str, ink: Color| {
        el().key(key)
            .role("button")
            .label(label)
            .focusable(true)
            .h(34.0)
            .px(18.0)
            .min_w(100.0)
            .center()
            .radius(8.0)
            .fill(t.surface)
            .border(1.0, t.border)
            .hover_fill(t.hover)
            .focus_ring(2.0, 1.5, t.focus_ring_color())
            .child(
                text(label)
                    .font(font(13.0, 600.0).lh(17.0))
                    .color(ink)
                    .a11y_hidden(),
            )
    };
    row()
        .key("compact-footer-controls")
        .w_full()
        .h(48.0)
        .gap(10.0)
        .center()
        .child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), None)
                .h(1.0)
                .fill(t.border_subtle())
                .a11y_hidden(),
        )
        .child(
            button("compact-foot-tray", "Minimize to Tray", t.body).on_press(
                |s: &mut AppState, tx: &mut Tx| {
                    if s.tray_available {
                        s.minimize_to_tray();
                    } else {
                        tx.minimize();
                    }
                },
            ),
        )
        .child(
            button("compact-foot-settings", "Settings", t.cyan)
                .on_press(|s: &mut AppState| crate::menus::open_settings(s)),
        )
        .child(
            button("compact-foot-quit", "Quit", t.red_text)
                .on_press(|s: &mut AppState, tx: &mut Tx| crate::request_quit(s, tx)),
        )
}

/// The profiles as chips: plain dictation, Standard cleanup, then the user's own.
fn profiles(s: &AppState, t: &Theme) -> El {
    let choices = [
        ("plain", "", "Plain"),
        ("standard-cleanup", "standard-cleanup", "Standard"),
    ]
    .into_iter()
    .chain(
        s.profiles
            .iter()
            .map(|p| (p.id.as_str(), p.id.as_str(), p.name.as_str())),
    );
    let mut chips = row().w_full().gap(6.0).flex_wrap();
    for (key, id, name) in choices {
        let on = s.start_profile_id() == id;
        let id = id.to_owned();
        chips = chips.child(
            el().key(format!("compact-profile-{key}"))
                .role("radio")
                .label(name.to_owned())
                .checked(on)
                .focusable(true)
                .h(28.0)
                .px(11.0)
                .max_w(260.0)
                .center()
                .radius(8.0)
                .fill(if on { t.tint } else { t.surface })
                .border(1.0, if on { t.accent_soft } else { t.border })
                .hover_brightness(1.08)
                .focus_ring(1.5, 1.0, t.focus_ring_color())
                .on_press(move |s: &mut AppState| s.choose_start_profile(&id))
                .child(
                    text(name.to_owned())
                        .font(font(12.0, 600.0).lh(16.0))
                        .color(if on { t.text } else { t.body })
                        .truncate()
                        .a11y_hidden(),
                ),
        );
    }
    col()
        .key("compact-profile-strip")
        .w_full()
        .gap(6.0)
        .child(section_label(t, "Profile"))
        .child(chips)
}

fn pickers(s: &AppState, t: &Theme) -> El {
    let microphone = s
        .settings
        .audio_input_device_id
        .as_deref()
        .and_then(|id| s.devices.iter().find(|d| d.id == id))
        .map_or("System default", |d| d.name.as_str());
    let language = if s.settings.active_language.is_empty() {
        &s.settings.language
    } else {
        &s.settings.active_language
    };
    let picker = |key: &'static str,
                  label: &'static str,
                  value: String,
                  mark: &'static rune::Icon,
                  menu: DropdownMenu| {
        row()
            .key(key)
            .role("button")
            .label(format!("{label}: {value}"))
            .focusable(true)
            .w(0.0)
            .grow(1.0)
            .min_w(0.0)
            .h(32.0)
            .px(10.0)
            .gap(7.0)
            .center_y()
            .radius(8.0)
            .fill(t.surface)
            .border(1.0, t.border)
            .hover_fill(t.hover)
            .on_press(move |s: &mut AppState| s.open_menu(menu, key))
            .child(icon(mark, 15.0).color(t.muted))
            .child(
                text(value)
                    .font(font(12.0, 500.0).lh(16.0))
                    .color(t.text)
                    .truncate()
                    .grow(1.0),
            )
            .child(icon(&icons::CHEVRON_DOWN, 13.0).color(t.muted))
    };
    row()
        .key("compact-quick-switchers")
        .w_full()
        .gap(8.0)
        .child(picker(
            "compact-mic-pick",
            "Microphone",
            microphone.to_owned(),
            &icons::MIC,
            DropdownMenu::Mic,
        ))
        .child(picker(
            "compact-lang-pick",
            "Language",
            ow_core::catalog::language_label(language).to_string(),
            &icons::GLOBE,
            DropdownMenu::Lang,
        ))
}

fn words_box(t: &Theme, key: &'static str, words: &str, placeholder: bool) -> El {
    col()
        .key(key)
        .w_full()
        .max_h(120.0)
        .scroll(ScrollSpec::default())
        .child(
            text(words.to_owned())
                .font(font(13.0, 420.0).lh(19.0))
                .color(if placeholder { t.faint } else { t.text })
                .wrap()
                .w_full(),
        )
}

fn live_words(s: &AppState, t: &Theme) -> El {
    let words = s.live_preview_text.trim();
    let empty = words.is_empty();
    crate::widgets::card(t)
        .key("compact-live-preview")
        .padding(12.0)
        .gap(6.0)
        .child(section_label(t, "Live preview"))
        .child(words_box(
            t,
            "compact-live-preview-scroll",
            if empty {
                "Your words show up here as you speak."
            } else {
                words
            },
            empty,
        ))
}

fn latest_transcript(s: &AppState, t: &Theme, entry: &UiHistoryEntry) -> El {
    let copy_key = format!("compact-copy-{}", entry.id);
    let copied = s.copied_key.as_ref().is_some_and(|(k, _)| k == &copy_key);
    let words = entry.text.clone();
    let open = entry.clone();
    crate::widgets::card(t)
        .key(format!("compact-latest-{}", entry.id))
        .padding(12.0)
        .gap(6.0)
        .child(
            row()
                .w_full()
                .center_y()
                .child(section_label(t, "Latest transcript").grow(1.0))
                .child(link_button(t, "compact-latest-open", "Open").on_press(
                    move |s: &mut AppState| {
                        s.open_history_entry(open.clone());
                        s.switch_window_mode(WindowMode::Normal);
                    },
                ))
                .child(
                    icon_button(
                        t,
                        "compact-latest-copy",
                        if copied { "Copied" } else { "Copy" },
                        if copied { &icons::CHECK } else { &icons::COPY },
                        if copied { t.green_text } else { t.muted },
                        28.0,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.copy_text(copy_key.clone(), words.clone(), tx);
                    }),
                ),
        )
        .child(words_box(t, "compact-latest-scroll", &entry.text, false))
}
