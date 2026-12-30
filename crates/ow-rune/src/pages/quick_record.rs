//! Quick Record screen wired directly to `AppController`: live dictation controls,
//! microphone / language / overlay look selectors, live GPU audio level meter, cleanup profile
//! cards, audio file upload queue, live preview, result viewer, and recent recordings list.

use crate::bridge::ProbedUploadInfo;
use crate::icons;
use crate::looks::{BAND_H, listen, look_label, meter};
use crate::state::{AppState, DropdownMenu, OverlayPhase};
use crate::theme::{MORPH, Theme, font, profile_tone, profile_wash};
use crate::voice::Voice;
use crate::widgets::{
    badge, card, danger_button, empty_state, fmt_clock, fmt_duration_ms, heading, icon_button,
    panel, pill_button, ref_chip, section_label, short_timestamp, switch,
};
use ow_app::controller::{UiAppSettingsPatch, UiHistoryEntry, UiUploadFileInput};
use rune::tok::motion;
use rune::{
    Color, El, ScrollSpec, Shape, Transition, Tx, canvas_with, canvas_with_live, col, el, icon,
    row, text,
};
use std::sync::Arc;

#[must_use]
pub fn view(s: &AppState, t: &Theme, wide: bool, content_w: f32) -> El {
    if wide {
        row()
            .key("quick-record-wide")
            .w_full()
            .h_full()
            .px(22.0)
            .pt(16.0)
            .pb(18.0)
            .gap(16.0)
            .child(
                col()
                    .key("qr-left-scroll")
                    .w(324.0)
                    .h_full()
                    .scroll(ScrollSpec::default())
                    .child(controls_column(s, t).w(324.0)),
            )
            .child(
                panel(t).grow(1.0).min_w(0.0).h_full().child(
                    col()
                        .key("qr-stage-scroll")
                        .w_full()
                        .h_full()
                        .scroll(ScrollSpec::default())
                        .child(stage_panel(s, t, (content_w - 384.0).max(320.0)).padding(24.0)),
                ),
            )
    } else {
        col()
            .key("qr-narrow-scroll")
            .w_full()
            .h_full()
            .scroll(ScrollSpec::default())
            .child(
                col()
                    .w_full()
                    .padding(14.0)
                    .pb(96.0)
                    .gap(14.0)
                    .child(record_action_card(s, t))
                    .child(
                        panel(t)
                            .w_full()
                            .child(stage_panel(s, t, content_w - 28.0).padding(18.0)),
                    )
                    .child(input_settings_card(s, t))
                    .child(upload_card(s, t)),
            )
    }
}

fn controls_column(s: &AppState, t: &Theme) -> El {
    col()
        .gap(14.0)
        .pb(18.0)
        .child(record_action_card(s, t))
        .child(input_settings_card(s, t))
        .child(upload_card(s, t))
}

fn record_action_card(s: &AppState, t: &Theme) -> El {
    let recording = s.overlay_phase == OverlayPhase::Recording;
    let busy = s.is_busy_dictating();
    let label = match s.overlay_phase {
        OverlayPhase::Recording => format!("Stop Recording  {}", fmt_clock(s.recording_secs)),
        OverlayPhase::Transcribing => "Transcribing…".into(),
        OverlayPhase::Cleaning => "Cleaning up…".into(),
        _ => "Start Recording".into(),
    };

    let primary_btn = row()
        .key("qr-record-btn")
        .role("button")
        .label(label.clone())
        .focusable(true)
        .w_full()
        .h(52.0)
        .gap(10.0)
        .center()
        .radius(13.0)
        .continuous_corners()
        .fill(if recording {
            t.red
        } else if busy {
            t.accent.alpha(0.75)
        } else {
            t.accent
        })
        .hover_brightness(1.08)
        .press_scale(0.98)
        .on_press(|s: &mut AppState, tx: &mut Tx| s.dispatch_toggle_dictation(tx))
        .child(
            icon(
                if recording {
                    &icons::SQUARE
                } else {
                    &icons::MIC
                },
                18.0,
            )
            .color(Color::WHITE),
        )
        .child(text(label).font(font(14.5, 650.0)).color(Color::WHITE));

    let voice_arc = Arc::clone(&s.meter_voice);
    let colors = [t.accent, t.green, t.amber, t.border];
    let meter_view = el()
        .key("qr-level-meter")
        .w_full()
        .h(34.0)
        .px(6.0)
        .py(4.0)
        .radius(9.0)
        .fill(t.field)
        .border(1.0, t.border)
        .child(
            canvas_with_live(&s.meter_rev, move |[w, h], _, shape: Shape| {
                let v = voice_arc
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_else(|_| Voice::new());
                meter(shape, &v, w, h, colors)
            })
            .w_full()
            .h_full()
            .a11y_hidden(),
        );

    let mut c = card(t)
        .gap(12.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(text("Quick Record").font(font(16.0, 650.0)).color(t.text))
                .child(badge(
                    if s.settings.record_toggle_hotkey.is_empty() {
                        "Hotkey off".to_string()
                    } else {
                        s.settings.record_toggle_hotkey.clone()
                    },
                    t.muted,
                    t.field,
                )),
        )
        .child(primary_btn)
        .child(meter_view);

    if busy {
        c = c.child(
            danger_button(
                t,
                "qr-cancel-btn",
                "Cancel Recording (Esc)",
                Some(&icons::X),
            )
            .w_full()
            .on_press(|s: &mut AppState, tx: &mut Tx| s.dispatch_cancel_dictation(tx)),
        );
    } else {
        let mic_testing = s.mic_test_active;
        c = c.child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    pill_button(
                        t,
                        "qr-mic-test",
                        if mic_testing {
                            "Stop Mic Test"
                        } else {
                            "Test Mic"
                        },
                        Some(&icons::VOLUME),
                        false,
                    )
                    .grow(1.0)
                    .on_press(move |s: &mut AppState| {
                        let dev = s.settings.audio_input_device_id.clone();
                        if let Some(b) = s.backend.clone() {
                            b.toggle_mic_test(!mic_testing, dev);
                        } else {
                            s.mic_test_active = !mic_testing;
                        }
                    }),
                )
                .child(
                    pill_button(
                        t,
                        "qr-look-pick",
                        look_label(s.look),
                        Some(&icons::SPARKLES),
                        false,
                    )
                    .on_press(|s: &mut AppState| s.menu = Some(DropdownMenu::Look)),
                ),
        );
    }

    c
}

fn input_settings_card(s: &AppState, t: &Theme) -> El {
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

    let picker_row = |key: &'static str,
                      label: &'static str,
                      value: String,
                      mark: &'static rune::Icon,
                      menu: DropdownMenu| {
        row()
            .key(key)
            .role("button")
            .label(format!("{label}: {value}"))
            .focusable(true)
            .w_full()
            .h(40.0)
            .px(12.0)
            .gap(10.0)
            .center_y()
            .radius(10.0)
            .fill(t.field)
            .border(1.0, t.border)
            .hover_fill(t.hover)
            .on_press(move |s: &mut AppState| s.menu = Some(menu))
            .child(icon(mark, 15.0).color(t.muted))
            .child(
                text(value)
                    .font(font(13.0, 500.0))
                    .color(t.text)
                    .truncate()
                    .grow(1.0),
            )
            .child(icon(&icons::CHEVRON_DOWN, 14.0).color(t.muted))
    };

    let streaming = s.settings.streaming_enabled;
    let live_preview_allowed =
        s.runtime_status.live_preview_supported && !s.settings.echo_cancellation;
    let echo = s.settings.echo_cancellation;
    let auto_paste = s.settings.auto_paste;

    card(t)
        .gap(10.0)
        .child(section_label(t, "INPUT & DELIVERY"))
        .child(picker_row(
            "qr-mic-picker",
            "Microphone",
            mic_name.to_string(),
            &icons::MIC,
            DropdownMenu::Mic,
        ))
        .child(picker_row(
            "qr-lang-picker",
            "Language",
            lang_name.to_string(),
            &icons::GLOBE,
            DropdownMenu::Lang,
        ))
        .child(
            toggle_row(
                t,
                "qr-streaming-sw",
                "Live preview",
                if !s.runtime_status.live_preview_supported {
                    "Unsupported by active model"
                } else if echo {
                    "Unavailable while echo cancellation is on"
                } else {
                    "Stream words while you speak"
                },
                streaming && live_preview_allowed,
                move |s, _| {
                    if !live_preview_allowed {
                        return;
                    }
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        streaming_enabled: Some(!streaming),
                        ..Default::default()
                    });
                },
            )
            .opacity(if live_preview_allowed { 1.0 } else { 0.55 }),
        )
        .child(toggle_row(
            t,
            "qr-autopaste-sw",
            "Auto-paste",
            "Insert transcript at cursor",
            auto_paste,
            move |s, _| {
                s.dispatch_patch_settings(UiAppSettingsPatch {
                    auto_paste: Some(!auto_paste),
                    ..Default::default()
                });
            },
        ))
        .child(toggle_row(
            t,
            "qr-echo-sw",
            "Echo cancellation",
            "Reduce speaker bleed",
            echo,
            move |s, _| {
                s.dispatch_patch_settings(UiAppSettingsPatch {
                    echo_cancellation: Some(!echo),
                    ..Default::default()
                });
            },
        ))
}

fn toggle_row(
    t: &Theme,
    key: &'static str,
    title: &'static str,
    detail: &'static str,
    on: bool,
    on_toggle: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    row()
        .w_full()
        .py(4.0)
        .center_y()
        .justify_between()
        .gap(10.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(title).font(font(13.0, 520.0)).color(t.text))
                .child(text(detail).font(font(11.5, 400.0)).color(t.muted)),
        )
        .child(switch(t, key, title, on, on_toggle))
}

fn format_file_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", (bytes + 512) / 1024)
    } else {
        format!("{bytes} B")
    }
}

fn format_channels(channels: u16) -> String {
    match channels {
        0 => String::new(),
        1 => "Mono".into(),
        2 => "Stereo".into(),
        n => format!("{n} ch"),
    }
}

fn format_media_meta(
    duration_sec: Option<f64>,
    sample_rate: Option<u32>,
    channels: Option<u16>,
    file_size_bytes: u64,
) -> String {
    let mut parts = Vec::new();
    if let Some(d) = duration_sec
        && d.is_finite()
        && d > 0.0
    {
        parts.push(fmt_duration_ms((d * 1000.0).round() as i64));
    }
    if let Some(sr) = sample_rate
        && sr > 0
    {
        let khz = f64::from(sr) / 1000.0;
        if (khz.fract()).abs() < 0.05 {
            parts.push(format!("{:.0} kHz", khz));
        } else {
            parts.push(format!("{:.1} kHz", khz));
        }
    }
    if let Some(ch) = channels {
        let label = format_channels(ch);
        if !label.is_empty() {
            parts.push(label);
        }
    }
    if file_size_bytes > 0 {
        parts.push(format_file_size(file_size_bytes));
    }
    parts.join(" · ")
}

fn probed_preview_card(t: &Theme, info: &ProbedUploadInfo) -> El {
    let meta = format_media_meta(
        Some(info.duration_sec),
        Some(info.sample_rate),
        Some(info.channels),
        info.file_size_bytes,
    );
    let enqueue_input = UiUploadFileInput {
        request_id: None,
        file_name: info.file_name.clone(),
        file_size_bytes: info.file_size_bytes,
        file_path: Some(info.file_path.clone()),
    };
    let reprobe_path = info.file_path.clone();

    col()
        .key("qr-probed-upload-card")
        .w_full()
        .padding(10.0)
        .gap(7.0)
        .radius(10.0)
        .fill(t.tint.alpha(0.6))
        .border(1.0, t.accent.alpha(0.45))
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
                        .grow(1.0)
                        .min_w(0.0)
                        .child(icon(&icons::FILE_TEXT, 13.0).color(t.accent_soft))
                        .child(
                            text(info.file_name.clone())
                                .font(font(12.5, 620.0))
                                .color(t.text)
                                .truncate(),
                        ),
                )
                .child(
                    icon_button(
                        t,
                        "qr-probed-dismiss",
                        "Dismiss probed file",
                        &icons::X,
                        t.muted,
                        22.0,
                    )
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        if let Some(b) = s.backend.as_ref() {
                            b.clear_last_probed_upload();
                        }
                        tx.wake_after(std::time::Duration::ZERO);
                    }),
                ),
        )
        .child(
            text(if meta.is_empty() {
                "Ready to transcribe locally".to_string()
            } else {
                meta
            })
            .font(font(11.5, 500.0))
            .color(t.accent_soft),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .child(
                    pill_button(
                        t,
                        "qr-probed-enqueue",
                        "Transcribe",
                        Some(&icons::PLAY),
                        true,
                    )
                    .grow(1.0)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        let model = s.settings.selected_model_id.clone();
                        if let Some(b) = s.backend.clone() {
                            b.clear_last_probed_upload();
                            b.enqueue_upload_files(vec![enqueue_input.clone()], model);
                        }
                        tx.wake_after(std::time::Duration::ZERO);
                    }),
                )
                .child(
                    pill_button(
                        t,
                        "qr-probed-reprobe",
                        "Re-probe",
                        Some(&icons::REFRESH),
                        false,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.probe_upload_file(reprobe_path.clone());
                        }
                    }),
                ),
        )
}

fn upload_card(s: &AppState, t: &Theme) -> El {
    let mut c = card(t)
        .gap(10.0)
        .child(section_label(t, "TRANSCRIBE AUDIO FILES"))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    pill_button(
                        t,
                        "qr-upload-pick",
                        "Choose File",
                        Some(&icons::UPLOAD),
                        false,
                    )
                    .grow(1.0)
                    .min_w(0.0)
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        let model = s.settings.selected_model_id.clone();
                        if let Some(b) = s.backend.clone() {
                            b.pick_and_enqueue_upload_files(model);
                        } else {
                            s.toast(
                                "File upload requires a live backend session",
                                crate::state::ToastTone::Info,
                                tx,
                            );
                        }
                    }),
                )
                .child(
                    pill_button(t, "qr-upload-probe", "Probe", Some(&icons::SCAN), false)
                        .help("Inspect audio duration, sample rate & channels before queuing")
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            if let Some(b) = s.backend.clone() {
                                b.pick_and_probe_upload_file();
                            } else {
                                s.toast(
                                    "Audio file probing requires a live backend session",
                                    crate::state::ToastTone::Info,
                                    tx,
                                );
                            }
                        }),
                ),
        );

    if let Some(probed) = s.backend.as_ref().and_then(|b| b.last_probed_upload()) {
        c = c.child(probed_preview_card(t, &probed));
    }

    if s.upload_jobs.is_empty() {
        c = c.child(
            text("Transcribe WAV, MP3, M4A, FLAC, or MP4 recordings locally. Use the probe icon to inspect duration & audio format first.")
                .font(font(12.0, 400.0).lh(17.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        );
    } else {
        for job in s.upload_jobs.iter().take(6) {
            let jid = job.id.clone();
            let pct = (job.progress.min(100) as f32) / 100.0;
            let bar_color = match job.status.as_str() {
                "completed" => t.green,
                "failed" | "canceled" => t.red,
                _ => t.accent,
            };
            let probed = s
                .backend
                .as_ref()
                .and_then(|b| b.probed_upload_for(&job.file_name));
            let meta = format_media_meta(
                job.duration_sec
                    .or_else(|| probed.as_ref().map(|p| p.duration_sec)),
                probed.as_ref().map(|p| p.sample_rate),
                probed.as_ref().map(|p| p.channels),
                job.file_size_bytes
                    .max(probed.as_ref().map_or(0, |p| p.file_size_bytes)),
            );

            let mut row_card = col()
                .key(format!("upload-{}", job.id))
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(5.0)
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .gap(6.0)
                        .child(
                            text(job.file_name.clone())
                                .font(font(12.5, 520.0))
                                .color(t.text)
                                .truncate()
                                .grow(1.0),
                        )
                        .child(badge(
                            format!("{} {}%", job.status, job.progress),
                            t.accent_soft,
                            t.tint,
                        ))
                        .child(
                            icon_button(
                                t,
                                format!("upload-rm-{}", job.id),
                                "Cancel or remove upload",
                                &icons::X,
                                t.muted,
                                22.0,
                            )
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.remove_upload_job(jid.clone());
                                } else {
                                    s.upload_jobs.retain(|j| j.id != jid);
                                }
                            }),
                        ),
                );
            if !meta.is_empty() {
                row_card =
                    row_card.child(text(meta).font(font(11.0, 460.0)).color(t.muted).truncate());
            }
            c = c.child(
                row_card.child(
                    row()
                        .w_full()
                        .h(4.0)
                        .radius(2.0)
                        .fill(t.border)
                        .child(
                            el().grow(pct.max(0.03))
                                .h_full()
                                .radius(2.0)
                                .fill(bar_color),
                        )
                        .child(el().grow((1.0 - pct.max(0.03)).max(0.001))),
                ),
            );
        }
    }
    c
}

fn speech_setup_banner(s: &AppState, t: &Theme) -> Option<El> {
    if s.booting || s.runtime_status.ready {
        return None;
    }
    let missing: Vec<_> = s
        .remote_extra
        .components
        .iter()
        .filter(|c| {
            c.status != "installed" && (c.id == s.settings.selected_model_id || c.kind == "runtime")
        })
        .take(3)
        .cloned()
        .collect();
    let offline = s.settings.hf_access_policy == "offline";
    let active_downloads: Vec<_> = s.quick_extra.downloads.values().cloned().collect();

    let mut banner = col()
        .key("qr-speech-setup-banner")
        .w_full()
        .padding(14.0)
        .gap(10.0)
        .radius(13.0)
        .fill(t.amber_wash)
        .border(1.0, t.amber.alpha(0.45))
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(icon(&icons::WARNING, 16.0).color(t.amber_text))
                        .child(
                            text(if s.runtime_status.message.trim().is_empty() {
                                "Speech runtime or model needs setup before recording.".to_string()
                            } else {
                                s.runtime_status.message.clone()
                            })
                            .font(font(13.0, 600.0))
                            .color(t.text)
                            .wrap(),
                        ),
                )
                .child(
                    pill_button(
                        t,
                        "qr-open-wizard",
                        "Setup Wizard",
                        Some(&icons::SPARKLES),
                        false,
                    )
                    .on_press(|s: &mut AppState| s.setup_wizard_open = true),
                ),
        );

    for dl in &active_downloads {
        banner = banner.child(
            col()
                .key(format!("qr-dl-{}", dl.id))
                .w_full()
                .gap(4.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .child(
                            text(if dl.message.is_empty() {
                                format!("Installing {}…", dl.id)
                            } else {
                                dl.message.clone()
                            })
                            .font(font(12.0, 520.0))
                            .color(t.text),
                        )
                        .child(
                            text(format!("{}%", dl.percent))
                                .font(font(12.0, 600.0))
                                .color(t.accent_soft),
                        ),
                )
                .child({
                    let frac = (f32::from(dl.percent) / 100.0).clamp(0.04, 1.0);
                    row()
                        .w_full()
                        .h(5.0)
                        .radius(3.0)
                        .fill(t.border)
                        .child(el().grow(frac).h_full().radius(3.0).fill(t.accent))
                        .child(el().grow((1.0 - frac).max(0.001)))
                }),
        );
    }

    let mut actions = row().w_full().gap(8.0).flex_wrap();
    if !offline {
        if let Some(first) = missing.first() {
            let pkg_id = first.id.clone();
            let pkg_name = first.name.clone();
            actions = actions.child(
                pill_button(
                    t,
                    "qr-install-pkg",
                    format!("Install {pkg_name}"),
                    Some(&icons::DOWNLOAD),
                    true,
                )
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.download_component(pkg_id.clone());
                    }
                }),
            );
        } else {
            actions = actions.child(
                pill_button(
                    t,
                    "qr-reload-rt",
                    "Reload Speech Engine",
                    Some(&icons::REFRESH),
                    true,
                )
                .on_press(|s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.reload_runtime();
                    }
                }),
            );
        }
    }
    actions = actions
        .child(
            pill_button(
                t,
                "qr-adopt-models",
                "Adopt Existing Models",
                Some(&icons::FOLDER),
                false,
            )
            .on_press(|s: &mut AppState| {
                s.setup_wizard.adopt_busy = true;
                if let Some(b) = s.backend.clone() {
                    b.adopt_existing_models(None);
                }
            }),
        )
        .child(
            pill_button(
                t,
                "qr-manage-models",
                "Audio & Speech Settings",
                Some(&icons::SLIDERS_HORIZONTAL),
                false,
            )
            .on_press(|s: &mut AppState| {
                s.settings_open = true;
                s.settings_group = crate::state::SettingsGroup::AudioSpeech;
            }),
        );

    Some(banner.child(actions))
}

fn gpu_crash_banner(s: &AppState, t: &Theme) -> Option<El> {
    let msg = s.remote_extra.gpu_crash_offer_message.as_ref()?;
    Some(
        row()
            .key("qr-gpu-crash-banner")
            .w_full()
            .padding(12.0)
            .gap(10.0)
            .center_y()
            .justify_between()
            .radius(12.0)
            .fill(t.red_wash)
            .border(1.0, t.red.alpha(0.5))
            .child(
                text(msg.clone())
                    .font(font(12.5, 520.0))
                    .color(t.red_text)
                    .wrap()
                    .grow(1.0),
            )
            .child(
                row()
                    .gap(6.0)
                    .child(
                        pill_button(t, "qr-gpu-cpu", "Switch to CPU", None, true).on_press(
                            |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.dismiss_gpu_crash_offer(true);
                                } else {
                                    s.remote_extra.gpu_crash_offer_message = None;
                                }
                            },
                        ),
                    )
                    .child(
                        pill_button(t, "qr-gpu-dismiss", "Keep GPU", None, false).on_press(
                            |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.dismiss_gpu_crash_offer(false);
                                } else {
                                    s.remote_extra.gpu_crash_offer_message = None;
                                }
                            },
                        ),
                    ),
            ),
    )
}

fn stage_panel(s: &AppState, t: &Theme, width: f32) -> El {
    // 1. Live recording / transcribing / cleaning stage
    if s.is_busy_dictating() {
        return live_dictation_stage(s, t);
    }

    // 2. Freshly completed result card
    if let Some(res_id) = &s.last_result_id
        && let Some(entry) = s.history.iter().find(|e| &e.id == res_id)
    {
        return result_stage(s, t, entry);
    }

    // 3. Idle home: "What are you making?" + AI Cleanup Profiles + Recent Dictations
    let plain_on = !s.settings.cleanup_enabled || s.selected_profile_id == "plain-dictation";

    let mut stage = col().key("qr-stage-idle").w_full().gap(16.0);
    if let Some(crash) = gpu_crash_banner(s, t) {
        stage = stage.child(crash);
    }
    if let Some(setup) = speech_setup_banner(s, t) {
        stage = stage.child(setup);
    }

    stage = stage
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .justify_between()
                .child(
                    heading(t, "What are you making?")
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(if width >= 500.0 {
                            el().size(76.0, 34.0)
                                .radius(9.0)
                                .center()
                                .fill(t.field)
                                .border(1.0, t.border)
                                .child({
                                    let look = s.look;
                                    let dark = t.dark;
                                    canvas_with(move |_, _| {
                                        listen(
                                            Shape::new(),
                                            look,
                                            &Voice::sample(),
                                            100.0,
                                            1.0,
                                            dark,
                                        )
                                        .view_box(100.0, BAND_H)
                                    })
                                    .size(64.0, 28.0)
                                    .a11y_hidden()
                                })
                        } else {
                            el()
                        })
                        .child(
                            pill_button(
                                t,
                                "qr-copy-last-raw",
                                "Copy Last Raw",
                                Some(&icons::COPY),
                                false,
                            )
                            .on_press(
                                |s: &mut AppState, tx: &mut Tx| {
                                    if let Some(b) = s.backend.clone() {
                                        b.copy_last_raw_dictation();
                                    } else if let Some(first) = s.history.first() {
                                        let raw = if first.raw_text.is_empty() {
                                            first.text.clone()
                                        } else {
                                            first.raw_text.clone()
                                        };
                                        s.copy_text("qr-raw-last", raw, tx);
                                    }
                                },
                            ),
                        )
                        .child(
                            pill_button(
                                t,
                                "qr-open-settings",
                                "Configure",
                                Some(&icons::SLIDERS_HORIZONTAL),
                                false,
                            )
                            .on_press(|s: &mut AppState| s.settings_open = true),
                        ),
                ),
        )
        .child(profile_card_wide(
            t,
            "profile-plain",
            "Plain dictation",
            "Transcription only — fast local speech without AI rewriting.",
            &icons::AUDIO_LINES,
            plain_on,
            0,
            |s, _| {
                s.selected_profile_id = "plain-dictation".into();
                s.dispatch_patch_settings(UiAppSettingsPatch {
                    cleanup_enabled: Some(false),
                    ..Default::default()
                });
            },
        ))
        .child(section_label(t, "AI CLEANUP PROFILES"));

    let cols = width >= 540.0;
    let enabled_profiles: Vec<_> = s.profiles.iter().collect();
    if enabled_profiles.is_empty() {
        stage = stage.child(empty_state(
            t,
            &icons::WAND_SPARKLES,
            "No AI cleanup profiles configured",
            "Open Settings → AI & Cleanup to add custom cleanup profiles or connect an LLM provider.",
        ));
    } else {
        let mut grid = col().w_full().gap(10.0);
        let chunk_size = if cols { 2 } else { 1 };
        for (row_idx, chunk) in enabled_profiles.chunks(chunk_size).enumerate() {
            let mut r = row().w_full().gap(12.0);
            for (offset, p) in chunk.iter().enumerate() {
                let idx = row_idx * chunk_size + offset + 1;
                let id = p.id.clone();
                let on = s.settings.cleanup_enabled && s.selected_profile_id == p.id;
                let ic = profile_icon(&p.id);
                let tile = profile_tile(
                    t,
                    format!("profile-{}", p.id),
                    &p.name,
                    if p.instructions.is_empty() {
                        "Custom AI text cleanup profile."
                    } else {
                        &p.instructions
                    },
                    ic,
                    on,
                    idx,
                    move |s, _| {
                        s.selected_profile_id = id.clone();
                        s.dispatch_patch_settings(UiAppSettingsPatch {
                            cleanup_enabled: Some(true),
                            ..Default::default()
                        });
                        if let Some(b) = s.backend.clone() {
                            b.select_cleanup_profile(id.clone());
                        }
                    },
                )
                .grow(1.0)
                .min_w(0.0);
                r = r.child(tile);
            }
            grid = grid.child(r);
        }
        stage = stage.child(grid);
    }

    // Recent dictations list
    stage = stage.child(
        row()
            .w_full()
            .mt(6.0)
            .center_y()
            .justify_between()
            .child(section_label(t, "RECENT DICTATIONS"))
            .child(
                row()
                    .key("qr-open-all-history")
                    .role("button")
                    .label("Open History")
                    .focusable(true)
                    .px(8.0)
                    .py(4.0)
                    .radius(6.0)
                    .hover_fill(t.hover)
                    .on_press(|s: &mut AppState| s.history_open = true)
                    .child(
                        text("View all →")
                            .font(font(12.0, 550.0))
                            .color(t.accent_soft),
                    ),
            ),
    );

    if s.history.is_empty() {
        stage = stage.child(empty_state(
            t,
            &icons::MIC,
            "No recordings yet",
            "Press Start Recording or your global hotkey to capture your first dictation.",
        ));
    } else {
        let mut recent = col().w_full().gap(4.0);
        for entry in s.history.iter().take(8) {
            recent = recent.child(recent_row(s, t, entry));
        }
        stage = stage.child(recent);
    }

    // Status footer bar (active speech runtime, voice routing status, Setup Wizard shortcut)
    let routing_badge = match &s.quick_extra.voice_routing {
        Some(vr) if vr.ready => badge("Voice routing ready", t.green_text, t.green_wash),
        Some(vr) if vr.enabled => badge(vr.message.clone(), t.amber_text, t.amber_wash),
        _ => badge("Voice routing off", t.muted, t.field),
    };
    stage = stage.child(
        row()
            .key("qr-footer-bar")
            .w_full()
            .mt(8.0)
            .pt(12.0)
            .center_y()
            .justify_between()
            .gap(8.0)
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(badge(
                        format!(
                            "{} · {}",
                            s.runtime_status.runtime_name, s.runtime_status.device_active
                        ),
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
                    .child(routing_badge),
            )
            .child(
                pill_button(
                    t,
                    "qr-footer-wizard",
                    "Setup Wizard",
                    Some(&icons::SPARKLES),
                    false,
                )
                .on_press(|s: &mut AppState| s.setup_wizard_open = true),
            ),
    );

    stage
}

fn live_dictation_stage(s: &AppState, t: &Theme) -> El {
    let title = match s.overlay_phase {
        OverlayPhase::Recording => format!("Listening · {}", fmt_clock(s.recording_secs)),
        OverlayPhase::Transcribing => "Transcribing speech…".into(),
        OverlayPhase::Cleaning => "Running AI cleanup…".into(),
        _ => "Working…".into(),
    };

    col()
        .key("qr-stage-live")
        .w_full()
        .gap(16.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(heading(t, title))
                .child(badge(look_label(s.look), t.accent_soft, t.tint)),
        )
        .child(
            el().w_full()
                .min_h(160.0)
                .padding(20.0)
                .radius(14.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    text(if s.live_preview_text.trim().is_empty() {
                        "Speak naturally — live words appear here as your speech model decodes."
                            .to_string()
                    } else {
                        s.live_preview_text.clone()
                    })
                    .font(font(16.0, 440.0).lh(25.0))
                    .color(if s.live_preview_text.trim().is_empty() {
                        t.faint
                    } else {
                        t.text
                    })
                    .wrap()
                    .w_full(),
                ),
        )
        .child(
            row()
                .gap(10.0)
                .child(
                    pill_button(
                        t,
                        "qr-live-stop",
                        "Finish & Insert",
                        Some(&icons::CHECK),
                        true,
                    )
                    .on_press(|s: &mut AppState, tx: &mut Tx| s.dispatch_toggle_dictation(tx)),
                )
                .child(
                    danger_button(t, "qr-live-cancel", "Discard", Some(&icons::X))
                        .on_press(|s: &mut AppState, tx: &mut Tx| s.dispatch_cancel_dictation(tx)),
                ),
        )
}

fn result_stage(s: &AppState, t: &Theme, entry: &UiHistoryEntry) -> El {
    let id = entry.id.clone();
    let copy_id = format!("result-{id}");
    let copied = s.copied_key.as_ref().is_some_and(|(k, _)| k == &copy_id);
    let restyled = s
        .quick_extra
        .restyled_preview
        .as_ref()
        .filter(|(eid, _, _)| eid == &entry.id);
    let display_text = restyled
        .map(|(_, _, txt)| txt.clone())
        .unwrap_or_else(|| entry.text.clone());
    let content = display_text.clone();
    let entry_clone = entry.clone();

    let mut header_meta = row().gap(6.0).center_y();
    if let Some(r) = &entry.reference {
        header_meta = header_meta.child(ref_chip(s, t, "qr-res", r));
    }
    if let Some((_, pname, _)) = restyled {
        header_meta = header_meta.child(badge(
            format!("Restyled: {pname}"),
            t.purple_text,
            t.purple_wash,
        ));
    }
    header_meta = header_meta.child(badge(
        format!(
            "{} words · {}",
            entry.word_count,
            fmt_duration_ms(entry.duration_ms)
        ),
        t.muted,
        t.field,
    ));

    // Restyle with profile pill strip
    let mut restyle_row = row().w_full().gap(6.0).center_y().flex_wrap().child(
        text(if s.quick_extra.restyle_busy {
            "Restyling…"
        } else {
            "Restyle as:"
        })
        .font(font(12.0, 560.0))
        .color(t.muted),
    );
    for p in s.profiles.iter().take(6) {
        let eid = entry.id.clone();
        let pid = p.id.clone();
        let pname = p.name.clone();
        let active = restyled.is_some_and(|(_, rn, _)| rn == &p.name);
        restyle_row = restyle_row.child(
            pill_button(
                t,
                format!("qr-restyle-{}", p.id),
                p.name.clone(),
                Some(&icons::WAND_SPARKLES),
                active,
            )
            .on_press(move |s: &mut AppState| {
                s.quick_extra.restyle_busy = true;
                if let Some(b) = s.backend.clone() {
                    b.restyle_dictation(eid.clone(), pid.clone(), pname.clone());
                } else {
                    s.quick_extra.restyle_busy = false;
                }
            }),
        );
    }

    col()
        .key("qr-stage-result")
        .w_full()
        .gap(14.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(heading(
                    t,
                    if entry.cleaned_up {
                        "Cleaned Transcript"
                    } else {
                        "Transcript"
                    },
                ))
                .child(header_meta),
        )
        .child(
            el().w_full()
                .padding(18.0)
                .radius(13.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    text(display_text)
                        .font(font(15.0, 440.0).lh(24.0))
                        .color(t.text)
                        .wrap()
                        .w_full()
                        .selectable(true),
                ),
        )
        .child(restyle_row)
        .child(
            row()
                .gap(8.0)
                .flex_wrap()
                .child(
                    pill_button(
                        t,
                        "qr-result-copy",
                        if copied { "Copied" } else { "Copy Text" },
                        Some(if copied { &icons::CHECK } else { &icons::COPY }),
                        true,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.copy_text(copy_id.clone(), content.clone(), tx);
                    }),
                )
                .child({
                    let raw_content = if entry.raw_text.trim().is_empty() {
                        entry.text.clone()
                    } else {
                        entry.raw_text.clone()
                    };
                    let raw_copy_key = format!("qr-res-raw-{id}");
                    let raw_copied = s
                        .copied_key
                        .as_ref()
                        .is_some_and(|(k, _)| k == &raw_copy_key);
                    pill_button(
                        t,
                        "qr-result-copy-raw",
                        if raw_copied { "Copied Raw" } else { "Copy Raw" },
                        Some(if raw_copied {
                            &icons::CHECK
                        } else {
                            &icons::AUDIO_LINES
                        }),
                        false,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.copy_text(raw_copy_key.clone(), raw_content.clone(), tx);
                    })
                })
                .child(
                    pill_button(
                        t,
                        "qr-result-inspect",
                        "Details & Audio",
                        Some(&icons::FILE_TEXT),
                        false,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.editing_title = rune::TextEdit::new(&entry_clone.title);
                        s.editing_notes =
                            rune::TextEdit::new(entry_clone.annotations.as_deref().unwrap_or(""));
                        s.editing_summary =
                            rune::TextEdit::new(entry_clone.annotations.as_deref().unwrap_or(""));
                        s.editing_tags = rune::TextEdit::new(entry_clone.tags.join(", "));
                        s.viewing_raw_tab = false;
                        s.viewing_entry = Some(entry_clone.clone());
                    }),
                )
                .child(
                    pill_button(t, "qr-result-retry", "Retry", Some(&icons::REFRESH), false)
                        .on_press(move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.retry_history_entry(id.clone());
                            }
                        }),
                )
                .child(
                    pill_button(t, "qr-result-back", "Back", Some(&icons::ARROW_LEFT), false)
                        .on_press(|s: &mut AppState| {
                            s.last_result_id = None;
                            s.quick_extra.restyled_preview = None;
                        }),
                ),
        )
}

fn recent_row(s: &AppState, t: &Theme, entry: &UiHistoryEntry) -> El {
    let id = entry.id.clone();
    let copy_key = format!("recent-copy-{id}");
    let copied = s.copied_key.as_ref().is_some_and(|(k, _)| k == &copy_key);
    let open_entry = entry.clone();
    let copy_text = entry.text.clone();
    let preview = entry.text.replace('\n', " ");

    row()
        .key(format!("qr-recent-{id}"))
        .w_full()
        .h(44.0)
        .pl(12.0)
        .pr(6.0)
        .gap(10.0)
        .center_y()
        .radius(10.0)
        .hover_fill(t.surface)
        .motion(MORPH)
        .transition(Transition::offset(0.0, -8.0))
        .role("button")
        .label(format!("Open recording {}", entry.title))
        .focusable(true)
        .on_press(move |s: &mut AppState| {
            s.editing_title = rune::TextEdit::new(&open_entry.title);
            s.editing_notes = rune::TextEdit::new(open_entry.annotations.as_deref().unwrap_or(""));
            s.viewing_raw_tab = false;
            s.viewing_entry = Some(open_entry.clone());
        })
        .child(
            icon(
                if entry.cleaned_up {
                    &icons::WAND_SPARKLES
                } else {
                    &icons::AUDIO_LINES
                },
                15.0,
            )
            .color(if entry.cleaned_up {
                t.purple_text
            } else {
                t.accent_soft
            }),
        )
        .child(
            text(preview)
                .font(font(13.0, 440.0))
                .color(t.body)
                .truncate()
                .grow(1.0),
        )
        .child(
            text(short_timestamp(&entry.created_at))
                .font(font(11.5, 400.0))
                .color(t.faint),
        )
        .child(
            icon_button(
                t,
                format!("qr-copy-{id}"),
                if copied { "Copied" } else { "Copy" },
                if copied { &icons::CHECK } else { &icons::COPY },
                if copied { t.green_text } else { t.muted },
                30.0,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.copy_text(copy_key.clone(), copy_text.clone(), tx);
            }),
        )
}

fn check_dot(t: &Theme, on: bool, tone: Color) -> El {
    el().size(20.0, 20.0)
        .center()
        .radius(10.0)
        .border(1.5, if on { tone } else { t.faint })
        .fill(if on { tone } else { tone.alpha(0.0) })
        .motion(motion::SNAPPY)
        .child(
            icon(&icons::CHECK, 12.0)
                .color(if t.dark { t.bg } else { Color::WHITE })
                .opacity(if on { 1.0 } else { 0.0 }),
        )
}

#[allow(clippy::too_many_arguments)]
fn profile_card_wide(
    t: &Theme,
    key: &'static str,
    name: &'static str,
    detail: &'static str,
    mark: &'static rune::Icon,
    on: bool,
    idx: usize,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let tone = profile_tone(t, idx);
    el().key(key)
        .role("radio")
        .label(name)
        .checked(on)
        .focusable(true)
        .w_full()
        .radius(13.0)
        .continuous_corners()
        .fill(if on { profile_wash(t, idx) } else { t.surface })
        .border(if on { 2.0 } else { 1.0 }, if on { tone } else { t.border })
        .hover_brightness(if t.dark { 1.1 } else { 0.98 })
        .press_scale(0.985)
        .on_press(on_press)
        .child(
            row()
                .w_full()
                .px(16.0)
                .h(64.0)
                .gap(14.0)
                .center_y()
                .child(icon(mark, 20.0).color(tone))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(3.0)
                        .child(text(name).font(font(14.5, 580.0)).color(t.text))
                        .child(
                            text(detail)
                                .font(font(12.0, 400.0))
                                .color(t.muted)
                                .truncate(),
                        ),
                )
                .child(check_dot(t, on, tone)),
        )
}

#[allow(clippy::too_many_arguments)]
fn profile_tile(
    t: &Theme,
    key: String,
    name: &str,
    detail: &str,
    mark: &'static rune::Icon,
    on: bool,
    idx: usize,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let tone = profile_tone(t, idx);
    el().key(key)
        .role("radio")
        .label(name.to_string())
        .checked(on)
        .focusable(true)
        .radius(13.0)
        .continuous_corners()
        .fill(profile_wash(t, idx))
        .border(
            if on { 2.0 } else { 1.0 },
            if on { tone } else { tone.alpha(0.15) },
        )
        .hover_brightness(if t.dark { 1.12 } else { 0.98 })
        .press_scale(0.985)
        .on_press(on_press)
        .child(
            col()
                .w_full()
                .padding(16.0)
                .min_h(116.0)
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .child(icon(mark, 21.0).color(tone))
                        .child(check_dot(t, on, tone)),
                )
                .child(text(name.to_string()).font(font(14.0, 600.0)).color(t.text))
                .child(
                    text(detail.to_string())
                        .font(font(12.0, 400.0).lh(16.5))
                        .color(t.muted)
                        .wrap()
                        .w_full(),
                ),
        )
}

fn profile_icon(id: &str) -> &'static rune::Icon {
    let lower = id.to_ascii_lowercase();
    if lower.contains("email") || lower.contains("mail") {
        &icons::MAIL
    } else if lower.contains("ticket") || lower.contains("bug") {
        &icons::BUG
    } else {
        &icons::WAND_SPARKLES
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_media_meta_renders_duration_rate_channels_and_size() {
        let meta = format_media_meta(Some(102.4), Some(48_000), Some(2), 3_565_158);
        assert_eq!(meta, "1:42 · 48 kHz · Stereo · 3.4 MB");

        let mono = format_media_meta(Some(14.0), Some(44_100), Some(1), 512 * 1024);
        assert_eq!(mono, "14s · 44.1 kHz · Mono · 512 KB");
    }
}
