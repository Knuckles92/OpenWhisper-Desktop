//! Compact Mode view (`CompactRecordView.tsx` parity):
//! - Sleek mini recorder with Record / Stop / Cancel buttons + hotkey badges
//! - Live 36-bar GPU audio level meter + Test Mic toggle
//! - Active AI cleanup profile selector strip (Plain + all configured profiles)
//! - Inline Microphone, Language & Overlay Look quick switchers
//! - Live streaming preview box while recording / transcribing / cleaning
//! - Latest transcript card with 1-click Copy, Copy Raw, and Open in Studio
//! - One-click Expand back to full Studio window

use crate::app_models::WindowMode;
use crate::icons;
use crate::looks::{ALL_LOOKS, look_label, meter};
use crate::state::{AppState, DropdownMenu, OverlayPhase, ToastTone};
use crate::theme::{Theme, font, profile_tone, profile_wash};
use crate::widgets::{badge, fmt_clock, fmt_duration_ms, icon_button, ref_chip};
use ow_app::controller::{UiAppSettingsPatch, UiHistoryEntry};
use ow_core::DictationState;
use rune::{
    Color, Cycle, El, ScrollSpec, Shape, Transition, Tx, canvas_with_live, col, el, icon, row, text,
};
use std::sync::Arc;

const RECORD_BREATHE: Cycle = Cycle {
    period: 1.5,
    phase: 0.0,
    stops: &[(0.0, 0.25), (0.5, 1.0), (1.0, 0.25)],
    still: 0.65,
    fps: Cycle::DISPLAY_RATE,
};

#[must_use]
pub fn view(s: &AppState, t: &Theme) -> El {
    let recording = s.overlay_phase == OverlayPhase::Recording
        || s.dictation_state == DictationState::Recording;
    let processing = matches!(
        s.overlay_phase,
        OverlayPhase::Transcribing | OverlayPhase::Cleaning
    );

    let record_key =
        if s.settings.global_hotkeys_enabled && !s.settings.record_toggle_hotkey.is_empty() {
            s.settings.record_toggle_hotkey.clone()
        } else {
            String::new()
        };
    let cancel_key = if s.settings.global_hotkeys_enabled && !s.settings.cancel_hotkey.is_empty() {
        s.settings.cancel_hotkey.clone()
    } else {
        String::new()
    };

    let status_text = if recording {
        if s.hands_free_active {
            format!("Hands-free · {}", fmt_clock(s.recording_secs))
        } else {
            format!("Recording · {}", fmt_clock(s.recording_secs))
        }
    } else if s.overlay_phase == OverlayPhase::Transcribing {
        "Transcribing…".into()
    } else if s.overlay_phase == OverlayPhase::Cleaning {
        "Cleaning up…".into()
    } else if s.overlay_phase == OverlayPhase::Done {
        "Transcription ready".into()
    } else if s.overlay_phase == OverlayPhase::Canceled {
        "Recording canceled".into()
    } else if s.overlay_phase == OverlayPhase::Error {
        "Recording error".into()
    } else if s.mic_test_active {
        "Testing microphone…".into()
    } else {
        "Ready to record".into()
    };

    let status_dot = if recording {
        el().size(9.0, 9.0)
            .radius(4.5)
            .fill(t.red)
            .cycle(RECORD_BREATHE)
    } else if s.overlay_phase == OverlayPhase::Cleaning {
        el().size(9.0, 9.0).radius(4.5).fill(t.purple)
    } else if processing {
        el().size(9.0, 9.0).radius(4.5).fill(t.accent)
    } else if s.overlay_phase == OverlayPhase::Done || s.runtime_status.ready {
        el().size(8.0, 8.0).radius(4.0).fill(t.green)
    } else {
        el().size(8.0, 8.0).radius(4.0).fill(t.amber)
    };

    let voice_ref = Arc::clone(&s.meter_voice);
    let meter_palette = [t.accent_soft, t.green, t.amber, t.border];
    let meter_el = canvas_with_live(&s.meter_rev, move |[w, h], _, shape: Shape| {
        let v = voice_ref
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|e| e.into_inner().clone());
        meter(shape, &v, w, h, meter_palette)
    })
    .key("compact-meter")
    .w_full()
    .h(26.0)
    .a11y_hidden();

    let header = row()
        .key("compact-header")
        .w_full()
        .center_y()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .grow(1.0)
                .min_w(0.0)
                .child(status_dot)
                .child(
                    text(status_text)
                        .font(font(14.5, 650.0))
                        .color(t.text)
                        .truncate(),
                ),
        )
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(badge(
                    s.runtime_status.device_active.clone(),
                    if s.runtime_status.ready {
                        t.green_text
                    } else {
                        t.amber_text
                    },
                    if s.runtime_status.ready {
                        t.green_wash
                    } else {
                        t.amber_wash
                    },
                ))
                .child(
                    row()
                        .key("compact-expand")
                        .role("button")
                        .label("Return to Full Studio")
                        .focusable(true)
                        .px(9.0)
                        .h(28.0)
                        .gap(5.0)
                        .center()
                        .radius(8.0)
                        .fill(t.tint)
                        .hover_brightness(1.1)
                        .press_scale(0.95)
                        .on_press(|s: &mut AppState| {
                            s.menu = None;
                            s.window_mode = WindowMode::Normal;
                        })
                        .child(icon(&icons::MAXIMIZE, 12.5).color(t.accent_soft))
                        .child(text("Expand").font(font(11.5, 620.0)).color(t.accent_soft)),
                ),
        );

    let mic_testing = s.mic_test_active;
    let meter_row = row()
        .key("compact-meter-row")
        .w_full()
        .px(10.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .radius(10.0)
        .fill(t.field)
        .border(1.0, t.border)
        .child(meter_el.grow(1.0))
        .child(
            icon_button(
                t,
                "compact-mic-test",
                if mic_testing {
                    "Stop microphone test"
                } else {
                    "Test microphone"
                },
                &icons::VOLUME,
                if mic_testing { t.accent_soft } else { t.muted },
                26.0,
            )
            .fill(if mic_testing { t.tint } else { t.surface })
            .border(1.0, t.border)
            .on_press(move |s: &mut AppState| {
                let dev = s.settings.audio_input_device_id.clone();
                if let Some(b) = s.backend.clone() {
                    b.toggle_mic_test(!mic_testing, dev);
                } else {
                    s.mic_test_active = !mic_testing;
                }
            }),
        );

    let transport_row = row()
        .key("compact-transport")
        .w_full()
        .gap(8.0)
        .child(transport_button(
            "compact-record-btn",
            if recording { "Recording" } else { "Record" },
            &record_key,
            &icons::MIC,
            if recording || processing {
                t.green_wash
            } else {
                t.green
            },
            if recording || processing {
                t.green.alpha(0.35)
            } else {
                t.green
            },
            if recording || processing {
                t.green_text
            } else {
                Color::WHITE
            },
            move |s: &mut AppState, tx: &mut Tx| {
                if !recording && !processing {
                    s.dispatch_toggle_dictation(tx);
                }
            },
        ))
        .child(transport_button(
            "compact-stop-btn",
            "Stop",
            &record_key,
            &icons::SQUARE,
            if recording { t.red } else { t.field },
            if recording { t.red } else { t.border },
            if recording { Color::WHITE } else { t.faint },
            move |s: &mut AppState, tx: &mut Tx| {
                if recording {
                    s.dispatch_toggle_dictation(tx);
                }
            },
        ))
        .child(transport_button(
            "compact-cancel-btn",
            "Cancel",
            &cancel_key,
            &icons::X,
            if recording { t.amber_wash } else { t.field },
            if recording {
                t.amber.alpha(0.6)
            } else {
                t.border
            },
            if recording { t.amber_text } else { t.faint },
            move |s: &mut AppState, tx: &mut Tx| {
                if recording {
                    s.dispatch_cancel_dictation(tx);
                }
            },
        ));

    // Active AI Cleanup Profile selector strip
    let profile_strip = build_profile_strip(s, t);

    // Quick switchers: Mic, Language, Overlay Look
    let quick_switchers = build_quick_switchers(s, t);

    let mut card = col()
        .key("compact-card")
        .w_full()
        .max_w(500.0)
        .padding(18.0)
        .gap(12.0)
        .radius(16.0)
        .continuous_corners()
        .fill(t.surface)
        .border(1.0, t.border_strong)
        .shadow(12.0, 32.0, t.shadow)
        .child(header)
        .child(meter_row)
        .child(transport_row)
        .child(profile_strip)
        .child(quick_switchers);

    // Live preview box while dictating/processing
    if s.is_busy_dictating() {
        card = card.child(live_preview_box(s, t));
    }

    // Latest transcript card with 1-click Copy & Copy Raw
    let latest_entry = s
        .last_result_id
        .as_deref()
        .and_then(|id| s.history.iter().find(|e| e.id == id))
        .or_else(|| s.history.first());
    if let Some(entry) = latest_entry {
        card = card.child(latest_transcript_card(s, t, entry));
    }

    // Compact footer controls: Settings, Minimize to Tray, Quit
    card = card.child(
        row()
            .key("compact-footer-controls")
            .w_full()
            .pt(6.0)
            .center_y()
            .justify_between()
            .gap(6.0)
            .child(
                row()
                    .gap(6.0)
                    .child(
                        crate::widgets::pill_button(
                            t,
                            "compact-foot-settings",
                            "Settings",
                            Some(&icons::SLIDERS_HORIZONTAL),
                            false,
                        )
                        .h(28.0)
                        .px(9.0)
                        .on_press(|s: &mut AppState| {
                            s.switch_window_mode(WindowMode::Normal);
                            s.settings_open = true;
                        }),
                    )
                    .child(
                        crate::widgets::pill_button(
                            t,
                            "compact-foot-tray",
                            "Hide to Tray",
                            Some(&icons::MINIMIZE),
                            false,
                        )
                        .h(28.0)
                        .px(9.0)
                        .on_press(|s: &mut AppState| {
                            if let Some(h) = &s.main_handle {
                                h.hide();
                            }
                        }),
                    ),
            )
            .child(
                crate::widgets::danger_button(t, "compact-foot-quit", "Quit", Some(&icons::X))
                    .h(28.0)
                    .px(9.0)
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        let mut reasons: Vec<String> = s
                            .backend
                            .as_ref()
                            .map(|b| {
                                b.controller()
                                    .busy_reasons()
                                    .into_iter()
                                    .map(str::to_string)
                                    .collect()
                            })
                            .unwrap_or_default();
                        if s.has_unsaved_walkthrough_edits() {
                            reasons.push("Unsaved Walkthrough review edits".into());
                        }
                        if reasons.is_empty() {
                            if let Some(b) = s.backend.clone() {
                                b.shutdown();
                            }
                            tx.quit();
                        } else {
                            s.quit_confirm = Some(crate::state::QuitConfirmState { reasons });
                            tx.wake_after(std::time::Duration::ZERO);
                        }
                    }),
            ),
    );

    let mut root = col()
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
                .child(
                    col()
                        .w_full()
                        .min_h(440.0)
                        .center()
                        .padding(18.0)
                        .child(card),
                ),
        );

    if let Some(menu) = s.menu {
        root = root.child(compact_dropdown_overlay(s, t, menu));
    }

    if let Some(toast) = &s.toast {
        let (dot_color, border_color) = match toast.tone {
            ToastTone::Success => (t.green, t.green.alpha(0.5)),
            ToastTone::Warning => (t.amber, t.amber.alpha(0.5)),
            ToastTone::Danger => (t.red, t.red.alpha(0.6)),
            ToastTone::Info => (t.accent, t.border_strong),
        };
        root = root.child(
            row()
                .key("compact-toast-wrap")
                .pin(Some(0.0), Some(14.0), Some(0.0), None)
                .justify_center()
                .transition(Transition::offset(0.0, -10.0))
                .child(
                    row()
                        .key("compact-toast")
                        .role("status")
                        .px(14.0)
                        .h(34.0)
                        .gap(8.0)
                        .center()
                        .radius(17.0)
                        .fill(t.surface)
                        .border(1.0, border_color)
                        .shadow(8.0, 22.0, t.shadow)
                        .child(el().size(7.0, 7.0).radius(3.5).fill(dot_color))
                        .child(
                            text(toast.message.clone())
                                .font(font(12.0, 540.0))
                                .color(t.text),
                        ),
                ),
        );
    }

    root
}

#[allow(clippy::too_many_arguments)]
fn transport_button(
    key: &'static str,
    label: &'static str,
    hotkey: &str,
    mark: &'static rune::Icon,
    bg: Color,
    border: Color,
    fg: Color,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let mut inner = col()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .h(52.0)
        .gap(2.0)
        .center()
        .radius(11.0)
        .continuous_corners()
        .fill(bg)
        .border(1.0, border)
        .hover_brightness(1.08)
        .press_scale(0.97)
        .on_press(on_press)
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(icon(mark, 14.0).color(fg))
                .child(text(label).font(font(13.5, 650.0)).color(fg)),
        );

    if !hotkey.is_empty() {
        inner = inner.child(
            text(hotkey.to_string())
                .font(font(9.5, 560.0))
                .color(fg.alpha(0.82))
                .truncate(),
        );
    }
    inner
}

fn build_profile_strip(s: &AppState, t: &Theme) -> El {
    let plain_on = !s.settings.cleanup_enabled || s.selected_profile_id == "plain-dictation";
    let mut chips = row().w_full().gap(6.0).flex_wrap();

    chips = chips.child(
        row()
            .key("compact-profile-plain")
            .role("radio")
            .label("Plain dictation")
            .checked(plain_on)
            .focusable(true)
            .px(10.0)
            .h(28.0)
            .gap(5.0)
            .center()
            .radius(9.0)
            .fill(if plain_on {
                profile_wash(t, 0)
            } else {
                t.field
            })
            .border(
                1.0,
                if plain_on {
                    profile_tone(t, 0)
                } else {
                    t.border
                },
            )
            .hover_brightness(if t.dark { 1.1 } else { 0.98 })
            .press_scale(0.96)
            .on_press(|s: &mut AppState| {
                s.selected_profile_id = "plain-dictation".into();
                s.dispatch_patch_settings(UiAppSettingsPatch {
                    cleanup_enabled: Some(false),
                    ..Default::default()
                });
            })
            .child(icon(&icons::AUDIO_LINES, 12.0).color(if plain_on {
                profile_tone(t, 0)
            } else {
                t.muted
            }))
            .child(
                text("Plain")
                    .font(font(11.5, if plain_on { 640.0 } else { 500.0 }))
                    .color(if plain_on { t.text } else { t.muted }),
            ),
    );

    for (idx, p) in s.profiles.iter().take(6).enumerate() {
        let active = s.settings.cleanup_enabled && s.selected_profile_id == p.id;
        let tone = profile_tone(t, idx + 1);
        let wash = profile_wash(t, idx + 1);
        let id = p.id.clone();
        chips = chips.child(
            row()
                .key(format!("compact-profile-{}", p.id))
                .role("radio")
                .label(p.name.clone())
                .checked(active)
                .focusable(true)
                .px(10.0)
                .h(28.0)
                .gap(5.0)
                .center()
                .radius(9.0)
                .fill(if active { wash } else { t.field })
                .border(1.0, if active { tone } else { t.border })
                .hover_brightness(if t.dark { 1.1 } else { 0.98 })
                .press_scale(0.96)
                .on_press(move |s: &mut AppState| {
                    s.selected_profile_id = id.clone();
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        cleanup_enabled: Some(true),
                        ..Default::default()
                    });
                    if let Some(b) = s.backend.clone() {
                        b.select_cleanup_profile(id.clone());
                    }
                })
                .child(icon(&icons::WAND_SPARKLES, 11.5).color(if active { tone } else { t.muted }))
                .child(
                    text(p.name.clone())
                        .font(font(11.5, if active { 640.0 } else { 500.0 }))
                        .color(if active { t.text } else { t.muted }),
                ),
        );
    }

    col()
        .key("compact-profile-strip")
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(text("PROFILE").font(font(10.5, 650.0)).color(t.muted))
                .child(if let Some(rp) = &s.quick_extra.recording_profile {
                    badge(format!("Active: {}", rp.name), t.purple_text, t.purple_wash)
                } else {
                    el()
                }),
        )
        .child(chips)
}

fn build_quick_switchers(s: &AppState, t: &Theme) -> El {
    let mic_name = s
        .settings
        .audio_input_device_id
        .as_deref()
        .and_then(|id| {
            s.devices
                .iter()
                .find(|d| d.id == id)
                .map(|d| d.name.as_str())
        })
        .unwrap_or("System Default");

    let lang_code = if s.settings.active_language.is_empty() {
        s.settings.language.as_str()
    } else {
        s.settings.active_language.as_str()
    };
    let lang_name = ow_core::catalog::language_label(lang_code);

    let chip = |key: &'static str,
                label: &'static str,
                value: String,
                mark: &'static rune::Icon,
                menu: DropdownMenu,
                grow_weight: f32| {
        row()
            .key(key)
            .role("button")
            .label(format!("{label}: {value}"))
            .focusable(true)
            .grow(grow_weight)
            .min_w(0.0)
            .h(34.0)
            .px(10.0)
            .gap(6.0)
            .center_y()
            .radius(9.0)
            .fill(t.field)
            .border(1.0, t.border)
            .hover_fill(t.hover)
            .press_scale(0.98)
            .on_press(move |s: &mut AppState| s.menu = Some(menu))
            .child(icon(mark, 13.0).color(t.muted))
            .child(
                text(value)
                    .font(font(12.0, 520.0))
                    .color(t.text)
                    .truncate()
                    .grow(1.0),
            )
            .child(icon(&icons::CHEVRON_DOWN, 12.0).color(t.muted))
    };

    row()
        .key("compact-quick-switchers")
        .w_full()
        .gap(8.0)
        .child(chip(
            "compact-mic-pick",
            "Microphone",
            mic_name.to_string(),
            &icons::MIC,
            DropdownMenu::Mic,
            1.4,
        ))
        .child(chip(
            "compact-lang-pick",
            "Language",
            lang_name.to_string(),
            &icons::GLOBE,
            DropdownMenu::Lang,
            1.0,
        ))
        .child(chip(
            "compact-look-pick",
            "Overlay Look",
            look_label(s.look).to_string(),
            &icons::SPARKLES,
            DropdownMenu::Look,
            0.9,
        ))
}

fn live_preview_box(s: &AppState, t: &Theme) -> El {
    let preview = s.live_preview_text.trim();
    let copy_txt = preview.to_string();
    let copied = s
        .copied_key
        .as_ref()
        .is_some_and(|(k, _)| k == "compact-live-copy");

    col()
        .key("compact-live-preview")
        .w_full()
        .padding(12.0)
        .gap(6.0)
        .radius(11.0)
        .fill(t.field)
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
                        .child(el().size(6.0, 6.0).radius(3.0).fill(t.accent_soft))
                        .child(
                            text("LIVE PREVIEW")
                                .font(font(10.5, 650.0))
                                .color(t.accent_soft),
                        ),
                )
                .child(if !preview.is_empty() {
                    row()
                        .key("compact-live-copy-btn")
                        .role("button")
                        .label("Copy live preview")
                        .focusable(true)
                        .px(8.0)
                        .h(22.0)
                        .gap(4.0)
                        .center()
                        .radius(7.0)
                        .fill(if copied { t.green_wash } else { t.surface })
                        .border(1.0, t.border)
                        .hover_fill(t.hover)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.copy_text("compact-live-copy", copy_txt.clone(), tx);
                        })
                        .child(
                            icon(if copied { &icons::CHECK } else { &icons::COPY }, 11.0)
                                .color(if copied { t.green_text } else { t.muted }),
                        )
                        .child(
                            text(if copied { "Copied" } else { "Copy" })
                                .font(font(10.5, 600.0))
                                .color(if copied { t.green_text } else { t.muted }),
                        )
                } else {
                    el()
                }),
        )
        .child(
            col()
                .key("compact-live-preview-scroll")
                .w_full()
                .max_h(88.0)
                .scroll(ScrollSpec::default())
                .child(
                    text(if preview.is_empty() {
                        "Speak naturally — live words appear here as you dictate.".to_string()
                    } else {
                        preview.to_string()
                    })
                    .font(font(13.0, 440.0).lh(19.0))
                    .color(if preview.is_empty() { t.faint } else { t.text })
                    .wrap()
                    .w_full(),
                ),
        )
}

fn latest_transcript_card(s: &AppState, t: &Theme, entry: &UiHistoryEntry) -> El {
    let copy_key = format!("compact-copy-{}", entry.id);
    let copied = s.copied_key.as_ref().is_some_and(|(k, _)| k == &copy_key);
    let raw_key = format!("compact-copy-raw-{}", entry.id);
    let copied_raw = s.copied_key.as_ref().is_some_and(|(k, _)| k == &raw_key);
    let copy_text = entry.text.clone();
    let raw_fallback = if entry.raw_text.trim().is_empty() {
        entry.text.clone()
    } else {
        entry.raw_text.clone()
    };
    let open_entry = entry.clone();

    let mut meta = row().gap(6.0).center_y();
    if let Some(r) = &entry.reference {
        meta = meta.child(ref_chip(s, t, "compact-latest", r));
    }
    if entry.cleaned_up {
        meta = meta.child(badge("AI Cleaned", t.purple_text, t.purple_wash));
    }
    meta = meta.child(badge(
        format!(
            "{}w · {}",
            entry.word_count,
            fmt_duration_ms(entry.duration_ms)
        ),
        t.muted,
        t.surface,
    ));

    col()
        .key(format!("compact-latest-{}", entry.id))
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(12.0)
        .fill(t.field)
        .border(1.0, t.border)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(6.0)
                .child(
                    text("LATEST TRANSCRIPT")
                        .font(font(10.5, 650.0))
                        .color(t.muted),
                )
                .child(meta),
        )
        .child(
            col()
                .key("compact-latest-scroll")
                .w_full()
                .max_h(84.0)
                .scroll(ScrollSpec::default())
                .child(
                    text(entry.text.clone())
                        .font(font(13.0, 440.0).lh(19.0))
                        .color(t.text)
                        .wrap()
                        .w_full(),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    row()
                        .key("compact-latest-copy")
                        .role("button")
                        .label("Copy latest transcript")
                        .focusable(true)
                        .px(10.0)
                        .h(28.0)
                        .gap(5.0)
                        .center()
                        .radius(8.0)
                        .fill(if copied { t.green } else { t.accent })
                        .hover_brightness(1.08)
                        .press_scale(0.96)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.copy_text(copy_key.clone(), copy_text.clone(), tx);
                        })
                        .child(
                            icon(if copied { &icons::CHECK } else { &icons::COPY }, 12.0)
                                .color(Color::WHITE),
                        )
                        .child(
                            text(if copied { "Copied" } else { "Copy" })
                                .font(font(11.5, 620.0))
                                .color(Color::WHITE),
                        ),
                )
                .child(
                    row()
                        .key("compact-latest-copy-raw")
                        .role("button")
                        .label("Copy raw transcript")
                        .focusable(true)
                        .px(10.0)
                        .h(28.0)
                        .gap(5.0)
                        .center()
                        .radius(8.0)
                        .fill(if copied_raw { t.green_wash } else { t.surface })
                        .border(1.0, t.border)
                        .hover_fill(t.hover)
                        .press_scale(0.96)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if let Some(b) = s.backend.clone() {
                                b.copy_last_raw_dictation();
                            } else {
                                s.copy_text(raw_key.clone(), raw_fallback.clone(), tx);
                            }
                        })
                        .child(
                            icon(
                                if copied_raw {
                                    &icons::CHECK
                                } else {
                                    &icons::AUDIO_LINES
                                },
                                12.0,
                            )
                            .color(if copied_raw {
                                t.green_text
                            } else {
                                t.text
                            }),
                        )
                        .child(
                            text(if copied_raw { "Copied Raw" } else { "Copy Raw" })
                                .font(font(11.5, 580.0))
                                .color(if copied_raw { t.green_text } else { t.text }),
                        ),
                )
                .child(el().grow(1.0))
                .child(
                    row()
                        .key("compact-latest-open")
                        .role("button")
                        .label("Open transcript in Studio")
                        .focusable(true)
                        .px(9.0)
                        .h(28.0)
                        .gap(5.0)
                        .center()
                        .radius(8.0)
                        .fill(t.surface)
                        .border(1.0, t.border)
                        .hover_fill(t.hover)
                        .press_scale(0.96)
                        .on_press(move |s: &mut AppState| {
                            s.open_history_entry(open_entry.clone());
                            s.switch_window_mode(WindowMode::Normal);
                        })
                        .child(icon(&icons::EXTERNAL_LINK, 11.5).color(t.muted))
                        .child(text("Details").font(font(11.5, 540.0)).color(t.muted)),
                ),
        )
}

fn compact_dropdown_overlay(s: &AppState, t: &Theme, menu: DropdownMenu) -> El {
    let mut sheet = col()
        .key("compact-dropdown-sheet")
        .w(290.0)
        .max_h(340.0)
        .padding(8.0)
        .gap(4.0)
        .radius(14.0)
        .continuous_corners()
        .fill(t.surface)
        .border(1.0, t.border_strong)
        .shadow(14.0, 40.0, t.shadow);

    let mut items = col().key("compact-dropdown-list").w_full().gap(2.0);
    match menu {
        DropdownMenu::Mic | DropdownMenu::MeetingMic => {
            sheet = sheet.child(
                text("Select Microphone")
                    .font(font(12.5, 620.0))
                    .color(t.muted)
                    .px(10.0)
                    .py(6.0),
            );
            let current = s.settings.audio_input_device_id.as_deref();
            items = items.child(
                menu_row(
                    t,
                    "compact-mic-default",
                    "System Default",
                    current.is_none(),
                )
                .on_press(|s: &mut AppState| {
                    s.menu = None;
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        audio_input_device_id: Some(None),
                        ..Default::default()
                    });
                }),
            );
            for (idx, dev) in s.devices.iter().enumerate() {
                let id = dev.id.clone();
                let on = current == Some(id.as_str());
                items = items.child(
                    menu_row(t, format!("compact-mic-{idx}-{}", dev.id), &dev.name, on).on_press(
                        move |s: &mut AppState| {
                            s.menu = None;
                            s.dispatch_patch_settings(UiAppSettingsPatch {
                                audio_input_device_id: Some(Some(id.clone())),
                                ..Default::default()
                            });
                        },
                    ),
                );
            }
        }
        DropdownMenu::Lang => {
            sheet = sheet.child(
                text("Dictation Language")
                    .font(font(12.5, 620.0))
                    .color(t.muted)
                    .px(10.0)
                    .py(6.0),
            );
            let langs: Vec<String> = if s.settings.language_options.is_empty() {
                vec![
                    "auto".into(),
                    "en".into(),
                    "es".into(),
                    "de".into(),
                    "fr".into(),
                ]
            } else {
                s.settings.language_options.clone()
            };
            for code in langs {
                let label = ow_core::catalog::language_label(&code);
                let on = s.settings.active_language == code || s.settings.language == code;
                let code_clone = code.clone();
                items = items.child(
                    menu_row(t, format!("compact-lang-{code}"), &label, on).on_press(
                        move |s: &mut AppState| {
                            s.menu = None;
                            s.dispatch_patch_settings(UiAppSettingsPatch {
                                active_language: Some(code_clone.clone()),
                                language: Some(code_clone.clone()),
                                ..Default::default()
                            });
                        },
                    ),
                );
            }
        }
        DropdownMenu::Look => {
            sheet = sheet.child(
                text("Recording Overlay Look")
                    .font(font(12.5, 620.0))
                    .color(t.muted)
                    .px(10.0)
                    .py(6.0),
            );
            for (look, key, name) in ALL_LOOKS {
                let on = s.look == look;
                items = items.child(
                    menu_row(t, format!("compact-look-{key}"), name, on).on_press(
                        move |s: &mut AppState| {
                            s.look = look;
                            s.menu = None;
                            s.dispatch_patch_settings(UiAppSettingsPatch {
                                overlay_look: Some(key.to_string()),
                                ..Default::default()
                            });
                        },
                    ),
                );
            }
        }
    }

    sheet = sheet.child(
        col()
            .key("compact-dropdown-scroll")
            .w_full()
            .max_h(276.0)
            .scroll(ScrollSpec::default())
            .child(items),
    );

    col()
        .key("compact-dropdown-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .center()
        .fill(Color::BLACK.alpha(0.32))
        .on_press(|s: &mut AppState| s.menu = None)
        .child(sheet)
}

fn menu_row(t: &Theme, key: impl Into<String>, label: &str, selected: bool) -> El {
    row()
        .key(key.into())
        .role("menuitemradio")
        .label(label.to_string())
        .checked(selected)
        .focusable(true)
        .w_full()
        .h(34.0)
        .px(10.0)
        .center_y()
        .justify_between()
        .radius(8.0)
        .fill(if selected { t.tint } else { t.surface })
        .hover_fill(if selected { t.tint } else { t.hover })
        .child(
            text(label.to_string())
                .font(font(12.5, if selected { 620.0 } else { 460.0 }))
                .color(t.text)
                .truncate(),
        )
        .child(
            icon(&icons::CHECK, 13.5)
                .color(t.accent_soft)
                .opacity(if selected { 1.0 } else { 0.0 }),
        )
}
