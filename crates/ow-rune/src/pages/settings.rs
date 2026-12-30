//! Full categorized & searchable OpenWhisper Settings dialog wired directly to `AppController`.
//! Covers all 9 categories: General, Audio & Speech, AI & Cleanup, Overlay & Look (all 11 looks
//! with live GPU preview), Personalize (Dictionary / Snippets / App Styles / Cleanup Rules CRUD),
//! Meetings & Guide, Automation & MCP, Remote Engine, and Storage & Updates.

use crate::app_models::{ActionEditorState, HotkeyCaptureState, ProfileEditorState};
use crate::icons;
use crate::looks::{ALL_LOOKS, BAND_H, listen};
use crate::pages::extra_modals::{edit_action_state, edit_profile_state};
use crate::state::{AppState, DropdownMenu, OVERLAY_PILL_W, PersonalizeTab, SettingsGroup};
use crate::theme::{Theme, font};
use crate::voice::Voice;
use crate::widgets::{
    badge, card, danger_button, divider, icon_button, modal_shell, pill_button, scroll_area,
    search_field, section_label, single_line_input, switch,
};
use ow_app::controller::{
    UiAppSettingsPatch, UiAppStyleRuleInput, UiCleanupRuleInput, UiDictionaryEntryInput,
    UiSnippetEntryInput,
};
use rune::tok::motion;
use rune::{
    Color, El, Icon, ScrollSpec, Shape, TextEdit, Tx, canvas_live, canvas_with, col, el, icon, row,
    text, text_input,
};

#[must_use]
pub fn modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let wide = w >= 780.0;
    let dw = (w - 48.0).min(980.0);
    let dh = (h - 48.0).min(680.0);

    let nav = settings_nav(s, t);
    let content = scroll_area("settings-body-scroll", settings_page_content(s, t, wide));

    let body = if wide {
        row()
            .w_full()
            .h_full()
            .child(nav)
            .child(el().w(1.0).h_full().fill(t.border))
            .child(content.grow(1.0).min_w(0.0).h_full())
    } else {
        col()
            .w_full()
            .h_full()
            .child(compact_nav_strip(s, t))
            .child(divider(t))
            .child(content.grow(1.0).min_h(0.0).w_full())
    };

    modal_shell(
        t,
        "settings-dialog",
        "Settings",
        (dw, dh),
        |s, _| s.settings_open = false,
        body,
    )
}

fn settings_nav(s: &AppState, t: &Theme) -> El {
    let mut list = col().w(224.0).h_full().fill(t.rail).padding(12.0).gap(6.0);
    list = list.child(search_field(
        t,
        "settings-search",
        "Filter settings…",
        &s.settings_query,
        |s| &mut s.settings_query,
        Some(|s, _| s.settings_query = TextEdit::new("")),
    ));

    let mut items = col()
        .key("settings-nav-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .mt(4.0)
        .gap(3.0)
        .scroll(ScrollSpec::default());

    for group in SettingsGroup::ALL {
        let on = s.settings_group == group;
        let mark = group_icon(group);
        let mut btn = row()
            .key(format!("set-nav-{}", group.label()))
            .role("tab")
            .label(group.label())
            .a11y_selected(on)
            .focusable(true)
            .w_full()
            .h(36.0)
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(9.0)
            .fill(if on { t.tint } else { t.rail })
            .on_press(move |s: &mut AppState| s.settings_group = group);
        if !on {
            btn = btn.hover_fill(t.hover);
        } else {
            btn = btn.border(1.0, t.accent.alpha(0.55));
        }
        items = items.child(
            btn.child(icon(mark, 15.0).color(if on { t.accent_soft } else { t.muted }))
                .child(
                    text(group.label())
                        .font(font(12.5, if on { 600.0 } else { 470.0 }))
                        .color(if on { t.text } else { t.muted })
                        .truncate(),
                ),
        );
    }

    list.child(items)
}

fn compact_nav_strip(s: &AppState, t: &Theme) -> El {
    let mut strip = row()
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(6.0)
        .fill(t.rail)
        .scroll(ScrollSpec::default());
    for group in SettingsGroup::ALL {
        let on = s.settings_group == group;
        strip = strip.child(
            pill_button(
                t,
                format!("cnav-{}", group.label()),
                group.label(),
                None,
                on,
            )
            .on_press(move |s: &mut AppState| s.settings_group = group),
        );
    }
    strip
}

fn group_icon(g: SettingsGroup) -> &'static Icon {
    match g {
        SettingsGroup::General => &icons::HOUSE,
        SettingsGroup::AudioSpeech => &icons::MIC,
        SettingsGroup::AiCleanup => &icons::WAND_SPARKLES,
        SettingsGroup::Appearance => &icons::SPARKLES,
        SettingsGroup::Personalize => &icons::BOOK,
        SettingsGroup::MeetingsWalkthrough => &icons::USERS,
        SettingsGroup::Automation => &icons::ZAP,
        SettingsGroup::Remote => &icons::WIFI,
        SettingsGroup::StorageUpdates => &icons::HARD_DRIVE,
    }
}

fn settings_page_content(s: &AppState, t: &Theme, wide: bool) -> El {
    let q = s.settings_query.text.trim().to_ascii_lowercase();
    if !q.is_empty() {
        return search_results_view(s, t, &q);
    }
    match s.settings_group {
        SettingsGroup::General => general_page(s, t),
        SettingsGroup::AudioSpeech => audio_speech_page(s, t),
        SettingsGroup::AiCleanup => ai_cleanup_page(s, t),
        SettingsGroup::Appearance => appearance_page(s, t, wide),
        SettingsGroup::Personalize => personalize_page(s, t),
        SettingsGroup::MeetingsWalkthrough => meetings_walkthrough_page(s, t),
        SettingsGroup::Automation => automation_page(s, t),
        SettingsGroup::Remote => remote_page(s, t),
        SettingsGroup::StorageUpdates => storage_updates_page(s, t),
    }
}

fn search_results_view(_s: &AppState, t: &Theme, q: &str) -> El {
    let mut out = col()
        .key("settings-search-results")
        .w_full()
        .padding(22.0)
        .gap(12.0)
        .child(
            text(format!("Matching settings for \"{q}\""))
                .font(font(16.0, 650.0))
                .color(t.text),
        );

    let mut matched = false;
    for group in SettingsGroup::ALL {
        let keywords = match group {
            SettingsGroup::General => {
                "general auto paste clipboard tray startup login hotkey theme dark light"
            }
            SettingsGroup::AudioSpeech => {
                "audio mic microphone speech model parakeet whisper gpu cuda cpu vad streaming noise echo"
            }
            SettingsGroup::AiCleanup => {
                "ai cleanup llm openai anthropic gemini api key prompt agent profile"
            }
            SettingsGroup::Appearance => {
                "overlay look bars ribbon wave aurora pulse dots fish glow fizz preview"
            }
            SettingsGroup::Personalize => {
                "personalize dictionary vocabulary snippet app style tone cleanup rule"
            }
            SettingsGroup::MeetingsWalkthrough => {
                "meeting notes insights recall dashboard walkthrough export pdf docx markdown"
            }
            SettingsGroup::Automation => "automation mcp server api webhook hook plugin action",
            SettingsGroup::Remote => "remote host engine pair tailscale lan client sharing",
            SettingsGroup::StorageUpdates => {
                "storage backup restore retention update version diagnostics reset"
            }
        };
        if keywords.contains(q) || group.label().to_ascii_lowercase().contains(q) {
            matched = true;
            out = out.child(
                row()
                    .key(format!("sfind-{}", group.label()))
                    .role("button")
                    .label(group.label())
                    .focusable(true)
                    .w_full()
                    .padding(14.0)
                    .radius(12.0)
                    .fill(t.surface)
                    .border(1.0, t.border)
                    .hover_fill(t.hover)
                    .center_y()
                    .justify_between()
                    .on_press(move |s: &mut AppState| {
                        s.settings_group = group;
                        s.settings_query = TextEdit::new("");
                    })
                    .child(
                        row()
                            .gap(10.0)
                            .center_y()
                            .child(icon(group_icon(group), 16.0).color(t.accent_soft))
                            .child(text(group.label()).font(font(14.0, 600.0)).color(t.text)),
                    )
                    .child(icon(&icons::CHEVRON_RIGHT, 15.0).color(t.muted)),
            );
        }
    }
    if !matched {
        out = out.child(
            text("No settings matched your filter.")
                .font(font(13.0, 450.0))
                .color(t.muted),
        );
    }
    out
}

fn page_wrap(title: &'static str, subtitle: &'static str, t: &Theme) -> El {
    col()
        .key(format!("settings-page-{title}"))
        .w_full()
        .padding(22.0)
        .gap(14.0)
        .child(
            col()
                .gap(4.0)
                .child(text(title).font(font(18.0, 650.0)).color(t.text))
                .child(text(subtitle).font(font(12.5, 420.0)).color(t.muted)),
        )
}

fn setting_switch(
    t: &Theme,
    key: &'static str,
    title: &'static str,
    detail: &'static str,
    on: bool,
    on_toggle: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    row()
        .w_full()
        .py(8.0)
        .center_y()
        .justify_between()
        .gap(16.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(title).font(font(13.5, 540.0)).color(t.text))
                .child(
                    text(detail)
                        .font(font(12.0, 400.0).lh(16.5))
                        .color(t.muted)
                        .wrap()
                        .w_full(),
                ),
        )
        .child(switch(t, key, title, on, on_toggle))
}

fn segmented_row(
    t: &Theme,
    key: &'static str,
    title: &'static str,
    detail: &'static str,
    options: &'static [(&'static str, &'static str)],
    current: &str,
    on_pick: fn(&mut AppState, &'static str),
) -> El {
    let mut group = row()
        .padding(3.0)
        .gap(3.0)
        .radius(9.0)
        .fill(t.field)
        .border(1.0, t.border);
    for (val, label) in options {
        let on = current.eq_ignore_ascii_case(val);
        group = group.child(
            row()
                .key(format!("{key}-{val}"))
                .role("radio")
                .label(*label)
                .checked(on)
                .focusable(true)
                .h(28.0)
                .px(11.0)
                .center()
                .radius(7.0)
                .fill(if on {
                    if t.dark { t.off } else { t.surface }
                } else {
                    Color::TRANSPARENT
                })
                .motion(motion::SNAPPY)
                .on_press(move |s: &mut AppState| on_pick(s, val))
                .child(
                    text(*label)
                        .font(font(12.0, if on { 600.0 } else { 460.0 }))
                        .color(if on { t.text } else { t.muted }),
                ),
        );
    }

    row()
        .w_full()
        .py(8.0)
        .center_y()
        .justify_between()
        .gap(16.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(title).font(font(13.5, 540.0)).color(t.text))
                .child(text(detail).font(font(12.0, 400.0)).color(t.muted)),
        )
        .child(group)
}

fn general_page(s: &AppState, t: &Theme) -> El {
    let st = &s.settings;
    let auto_paste = st.auto_paste;
    let copy_clip = st.copy_to_clipboard;
    let restore_clip = st.restore_clipboard;
    let min_tray = st.minimize_to_tray;
    let login = st.launch_at_login;
    let hotkeys_on = st.global_hotkeys_enabled;

    page_wrap(
        "General",
        "Dictation delivery, hotkeys, window behavior, and theme.",
        t,
    )
    .child(
        card(t)
            .gap(4.0)
            .child(section_label(t, "DELIVERY & CLIPBOARD"))
            .child(setting_switch(
                t,
                "set-autopaste",
                "Auto-paste into focused app",
                "Automatically paste finished transcripts into whichever window had focus.",
                auto_paste,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        auto_paste: Some(!auto_paste),
                        ..Default::default()
                    });
                },
            ))
            .child(divider(t))
            .child(setting_switch(
                t,
                "set-copy-clip",
                "Copy transcript to clipboard",
                "Keep the finished transcript ready to paste manually.",
                copy_clip,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        copy_to_clipboard: Some(!copy_clip),
                        ..Default::default()
                    });
                },
            ))
            .child(divider(t))
            .child(setting_switch(
                t,
                "set-restore-clip",
                "Restore previous clipboard after paste",
                "Safely restore whatever you had copied before dictating.",
                restore_clip,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        restore_clipboard: Some(!restore_clip),
                        ..Default::default()
                    });
                },
            )),
    )
    .child(
        card(t)
            .gap(4.0)
            .child(section_label(t, "TRIGGER & DESKTOP"))
            .child(segmented_row(
                t,
                "set-record-mode",
                "Recording trigger mode",
                "Choose how your global shortcut starts and finishes recording.",
                &[
                    ("toggle", "Toggle"),
                    ("hold", "Push-to-Talk"),
                    ("double_tap", "Double Tap"),
                ],
                &st.record_mode,
                |s, v| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        record_mode: Some(v.to_string()),
                        ..Default::default()
                    });
                },
            ))
            .child(divider(t))
            .child(setting_switch(
                t,
                "set-hotkeys",
                "Global shortcuts enabled",
                "Listen for recording, meeting, and walkthrough hotkeys across all apps.",
                hotkeys_on,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        global_hotkeys_enabled: Some(!hotkeys_on),
                        ..Default::default()
                    });
                },
            ))
            .child(divider(t))
            .child(setting_switch(
                t,
                "set-tray",
                "Minimize to system tray on close",
                "Keep OpenWhisper ready in the background when you close the main window.",
                min_tray,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        minimize_to_tray: Some(!min_tray),
                        ..Default::default()
                    });
                },
            ))
            .child(divider(t))
            .child(setting_switch(
                t,
                "set-login",
                "Launch at login",
                "Start OpenWhisper automatically when you sign in.",
                login,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        launch_at_login: Some(!login),
                        ..Default::default()
                    });
                },
            ))
            .child(divider(t))
            .child(segmented_row(
                t,
                "set-theme",
                "Theme",
                "Match your operating system or lock dark/light mode.",
                &[("system", "System"), ("dark", "Dark"), ("light", "Light")],
                &st.theme_mode,
                |s, v| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        theme_mode: Some(v.to_string()),
                        ..Default::default()
                    });
                },
            )),
    )
    .child(
        card(t)
            .gap(8.0)
            .child(section_label(t, "GLOBAL SHORTCUTS (CLICK TO REBIND)"))
            .child(shortcut_line(
                t,
                "recordToggleHotkey",
                "Toggle Dictation",
                &st.record_toggle_hotkey,
            ))
            .child(shortcut_line(
                t,
                "commandModeHotkey",
                "Command Mode",
                &st.command_mode_hotkey,
            ))
            .child(shortcut_line(
                t,
                "meetingToggleHotkey",
                "Meeting Mode",
                &st.meeting_toggle_hotkey,
            ))
            .child(shortcut_line(
                t,
                "walkthroughHotkey",
                "Start / Finish Walkthrough",
                &st.walkthrough_hotkey,
            ))
            .child(shortcut_line(
                t,
                "screenshotHotkey",
                "Snap Screenshot",
                &st.screenshot_hotkey,
            ))
            .child(shortcut_line(
                t,
                "pasteWalkthroughHotkey",
                "Paste Latest Walkthrough",
                &st.paste_walkthrough_hotkey,
            ))
            .child(shortcut_line(
                t,
                "scratchpadHotkey",
                "Open Scratchpad",
                &st.scratchpad_hotkey,
            )),
    )
}

fn shortcut_line(t: &Theme, field_key: &'static str, label: &'static str, key: &str) -> El {
    let cur = key.to_string();
    row()
        .w_full()
        .center_y()
        .justify_between()
        .child(text(label).font(font(13.0, 460.0)).color(t.body))
        .child(
            row()
                .key(format!("set-hk-{field_key}"))
                .role("button")
                .label(format!("Rebind {label}"))
                .focusable(true)
                .px(10.0)
                .h(28.0)
                .gap(6.0)
                .center()
                .radius(7.0)
                .fill(t.field)
                .border(1.0, t.border)
                .hover_fill(t.hover)
                .on_press(move |s: &mut AppState| {
                    s.hotkey_capture = Some(HotkeyCaptureState {
                        field_key: field_key.to_string(),
                        field_label: label.to_string(),
                        candidate: cur.clone(),
                        conflict: None,
                    });
                })
                .child(icon(&icons::KEYBOARD, 12.0).color(t.muted))
                .child(
                    text(if key.is_empty() { "Not set" } else { key })
                        .font(font(12.0, 600.0))
                        .color(if key.is_empty() { t.faint } else { t.text }),
                ),
        )
}

fn audio_speech_page(s: &AppState, t: &Theme) -> El {
    let st = &s.settings;
    let streaming = st.streaming_enabled;
    let vad = st.vad_enabled;
    let noise = st.noise_suppression;
    let echo = st.echo_cancellation;

    let mut models_card = card(t).gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "SPEECH MODELS"))
            .child(
                pill_button(
                    t,
                    "set-reload-rt",
                    "Reload Runtime",
                    Some(&icons::REFRESH),
                    false,
                )
                .on_press(|s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.reload_runtime();
                    }
                }),
            ),
    );

    for m in &s.models {
        let mid = m.id.clone();
        let backend = m.backend.clone();
        let active = m.active || m.id == st.selected_model_id;
        models_card = models_card.child(
            row()
                .key(format!("model-{}", m.id))
                .w_full()
                .padding(11.0)
                .gap(10.0)
                .center_y()
                .justify_between()
                .radius(10.0)
                .fill(if active { t.tint } else { t.field })
                .border(
                    1.0,
                    if active {
                        t.accent.alpha(0.6)
                    } else {
                        t.border
                    },
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(3.0)
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(text(m.name.clone()).font(font(13.5, 600.0)).color(t.text))
                                .child(badge(format!("{} MB", m.size_mb), t.muted, t.surface))
                                .child(if m.installed {
                                    badge("Installed", t.green_text, t.green_wash)
                                } else {
                                    badge("Available", t.muted, t.surface)
                                }),
                        )
                        .child(
                            text(format!("{} · {}", m.languages, m.description))
                                .font(font(11.5, 400.0))
                                .color(t.muted)
                                .truncate(),
                        ),
                )
                .child(
                    pill_button(
                        t,
                        format!("use-model-{}", m.id),
                        if active { "Active" } else { "Select" },
                        None,
                        active,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.dispatch_patch_settings(UiAppSettingsPatch {
                            selected_model_id: Some(mid.clone()),
                            selected_backend: Some(backend.clone()),
                            ..Default::default()
                        });
                    }),
                ),
        );
    }

    page_wrap(
        "Audio & Speech Engine",
        "Local ASR models, compute acceleration, microphone processing, and streaming.",
        t,
    )
    .child(
        card(t)
            .gap(8.0)
            .child(section_label(t, "RUNTIME STATUS"))
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(
                        col()
                            .gap(2.0)
                            .child(
                                text(s.runtime_status.runtime_name.clone())
                                    .font(font(14.0, 600.0))
                                    .color(t.text),
                            )
                            .child(
                                text(s.runtime_status.message.clone())
                                    .font(font(12.0, 400.0))
                                    .color(t.muted),
                            ),
                    )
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
                    )),
            )
            .child(divider(t))
            .child(segmented_row(
                t,
                "set-compute",
                "Compute device",
                "Use GPU (CUDA / Metal / Vulkan) when available or force CPU.",
                &[("auto", "Auto"), ("gpu", "GPU"), ("cpu", "CPU")],
                &st.compute_device,
                |s, v| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        compute_device: Some(v.to_string()),
                        ..Default::default()
                    });
                },
            )),
    )
    .child(models_card)
    .child(
        card(t)
            .gap(4.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(section_label(t, "MICROPHONE & CAPTURE"))
                    .child(
                        pill_button(t, "set-pick-mic", "Choose Mic", Some(&icons::MIC), false)
                            .on_press(|s: &mut AppState| s.menu = Some(DropdownMenu::Mic)),
                    ),
            )
            .child(setting_switch(
                t,
                "set-stream",
                "Live streaming preview",
                "Show partial words in real time while recording.",
                streaming,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        streaming_enabled: Some(!streaming),
                        ..Default::default()
                    });
                },
            ))
            .child(divider(t))
            .child(setting_switch(
                t,
                "set-vad",
                "Voice activity detection (VAD)",
                "Trim leading and trailing silence automatically.",
                vad,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        vad_enabled: Some(!vad),
                        ..Default::default()
                    });
                },
            ))
            .child(divider(t))
            .child(setting_switch(
                t,
                "set-noise",
                "Noise suppression",
                "Filter steady background fan and room hum.",
                noise,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        noise_suppression: Some(!noise),
                        ..Default::default()
                    });
                },
            ))
            .child(divider(t))
            .child(setting_switch(
                t,
                "set-echo",
                "Echo cancellation",
                "Suppress audio leaking from speakers into the mic.",
                echo,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        echo_cancellation: Some(!echo),
                        ..Default::default()
                    });
                },
            )),
    )
}

fn ai_cleanup_page(s: &AppState, t: &Theme) -> El {
    let st = &s.settings;
    let cleanup_on = st.cleanup_enabled;
    let mut keys_list = col().w_full().gap(6.0);
    for status in &s.api_keys {
        let prov = status.provider.clone();
        keys_list = keys_list.child(
            row()
                .key(format!("apikey-{}", status.provider))
                .w_full()
                .px(10.0)
                .py(8.0)
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .center_y()
                .justify_between()
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(icon(&icons::KEY, 14.0).color(t.muted))
                        .child(
                            text(status.provider.clone())
                                .font(font(13.0, 580.0))
                                .color(t.text),
                        )
                        .child(badge(
                            if status.configured {
                                format!("Configured ({})", status.source)
                            } else {
                                "Not set".into()
                            },
                            if status.configured {
                                t.green_text
                            } else {
                                t.muted
                            },
                            if status.configured {
                                t.green_wash
                            } else {
                                t.surface
                            },
                        )),
                )
                .child(if status.configured {
                    danger_button(t, format!("del-key-{prov}"), "Remove", None).on_press(
                        move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.delete_api_key(prov.clone());
                            }
                        },
                    )
                } else {
                    el()
                }),
        );
    }

    page_wrap(
        "AI & Text Cleanup",
        "LLM providers, keyring-backed API credentials, cleanup aggressiveness, and custom prompts.",
        t,
    )
    .child(
        card(t)
            .gap(6.0)
            .child(setting_switch(
                t,
                "set-ai-enable",
                "Enable AI cleanup",
                "Polish punctuation, remove filler words, and format spoken text using your chosen profile.",
                cleanup_on,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        cleanup_enabled: Some(!cleanup_on),
                        ..Default::default()
                    });
                },
            ))
            .child(divider(t))
            .child(segmented_row(
                t,
                "set-ai-level",
                "Cleanup level",
                "How strongly the LLM edits phrasing.",
                &[("light", "Light"), ("standard", "Standard"), ("thorough", "Thorough")],
                &st.cleanup_level,
                |s, v| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        cleanup_level: Some(v.to_string()),
                        ..Default::default()
                    });
                },
            ))
            .child(divider(t))
            .child(segmented_row(
                t,
                "set-ai-provider",
                "Default provider",
                "Cloud or local LLM endpoint used for text cleanup.",
                &[("openai", "OpenAI"), ("anthropic", "Anthropic"), ("gemini", "Gemini"), ("ollama", "Ollama")],
                &st.cleanup_provider,
                |s, v| {
                    s.api_key_provider = v.to_string();
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        cleanup_provider: Some(v.to_string()),
                        ..Default::default()
                    });
                },
            )),
    )
    .child(
        card(t)
            .gap(10.0)
            .child(section_label(t, "API CREDENTIALS (OS KEYRING)"))
            .child(keys_list)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        single_line_input(
                            t,
                            "set-apikey-input",
                            "Paste API key for selected provider…",
                            &s.api_key_input,
                            |s| &mut s.api_key_input,
                        )
                        .grow(1.0),
                    )
                    .child(
                        pill_button(t, "set-apikey-save", "Save Key", Some(&icons::SAVE), true)
                            .on_press(|s: &mut AppState| {
                                let key = s.api_key_input.text.trim().to_string();
                                let prov = s.api_key_provider.clone();
                                if !key.is_empty()
                                    && let Some(b) = s.backend.clone()
                                {
                                    b.save_api_key(prov, key);
                                }
                            }),
                    ),
            ),
    )
    .child(
        card(t)
            .gap(10.0)
            .child(section_label(t, "CUSTOM CLEANUP PROMPT"))
            .child(
                el().w_full()
                    .min_h(80.0)
                    .padding(10.0)
                    .radius(10.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(
                        text_input(&s.custom_prompt_input, font(13.0, 420.0).lh(19.0))
                            .key("set-custom-prompt")
                            .label("Custom cleanup prompt")
                            .w_full()
                            .color(t.text)
                            .placeholder("Optional extra instructions applied during cleanup…", t.faint)
                            .on_edit(|s: &mut AppState| &mut s.custom_prompt_input),
                    ),
            )
            .child(
                row().justify_end().child(
                    pill_button(t, "set-prompt-save", "Save Prompt", Some(&icons::CHECK), true)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            let prompt = s.custom_prompt_input.text.clone();
                            s.dispatch_patch_settings(UiAppSettingsPatch {
                                cleanup_custom_prompt: Some(prompt),
                                ..Default::default()
                            });
                            s.toast("Saved cleanup prompt", crate::state::ToastTone::Success, tx);
                        }),
                ),
            ),
    )
    .child(profiles_manager_card(s, t))
}

fn profiles_manager_card(s: &AppState, t: &Theme) -> El {
    let mut c = card(t).gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "AI CLEANUP PROFILES"))
            .child(
                pill_button(t, "set-prof-new", "New Profile", Some(&icons::PLUS), true).on_press(
                    |s: &mut AppState| {
                        s.profile_editor = Some(ProfileEditorState::default());
                    },
                ),
            ),
    );
    for p in &s.profiles {
        let clone_p = p.clone();
        c = c.child(
            row()
                .key(format!("set-prof-{}", p.id))
                .w_full()
                .padding(10.0)
                .center_y()
                .justify_between()
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text(p.name.clone()).font(font(13.0, 620.0)).color(t.text))
                        .child(
                            text(p.instructions.clone())
                                .font(font(11.5, 420.0))
                                .color(t.muted)
                                .truncate()
                                .w_full(),
                        ),
                )
                .child(
                    pill_button(
                        t,
                        format!("set-prof-ed-{}", p.id),
                        "Edit",
                        Some(&icons::EDIT),
                        false,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.profile_editor = Some(edit_profile_state(&clone_p));
                    }),
                ),
        );
    }
    c
}

fn appearance_page(s: &AppState, t: &Theme, wide: bool) -> El {
    let show_labels = s.settings.overlay_show_labels;
    let preview_pill = row()
        .w_full()
        .h(148.0)
        .center()
        .radius(14.0)
        .fill(t.field)
        .border(1.0, t.border)
        .child(
            col()
                .w(OVERLAY_PILL_W)
                .scale(if wide { 1.0 } else { 0.86 })
                .items_center()
                .radius(18.0)
                .continuous_corners()
                .fill(t.pill)
                .border(1.0, t.pill_border)
                .shadow(10.0, 26.0, t.shadow)
                .child(
                    canvas_live(&s.demo_band)
                        .key("set-demo-band")
                        .size(OVERLAY_PILL_W, BAND_H)
                        .a11y_hidden(),
                )
                .child(
                    row()
                        .h(26.0)
                        .gap(7.0)
                        .center()
                        .mb(4.0)
                        .child(el().size(8.0, 8.0).radius(4.0).fill(t.red))
                        .child(
                            text("Recording  0:04")
                                .font(font(12.0, 650.0))
                                .color(t.text),
                        ),
                ),
        );

    let per_row = if wide { 4 } else { 2 };
    let mut grid = col().key("look-grid").w_full().gap(10.0);
    for (row_idx, chunk) in ALL_LOOKS.chunks(per_row).enumerate() {
        let mut r = row().key(format!("look-row-{row_idx}")).w_full().gap(10.0);
        for &(look, key, name) in chunk {
            let on = s.look == look;
            let dark = t.dark;
            r = r.child(
                col()
                    .key(format!("look-card-{key}"))
                    .role("radio")
                    .label(name)
                    .checked(on)
                    .focusable(true)
                    .grow(1.0)
                    .min_w(0.0)
                    .items_center()
                    .gap(6.0)
                    .press_scale(0.96)
                    .on_press(move |s: &mut AppState| {
                        s.look = look;
                        s.dispatch_patch_settings(UiAppSettingsPatch {
                            overlay_look: Some(key.to_string()),
                            ..Default::default()
                        });
                    })
                    .child(
                        el().w_full()
                            .h(54.0)
                            .center()
                            .radius(11.0)
                            .fill(t.field)
                            .border(
                                if on { 2.0 } else { 1.0 },
                                if on { t.accent_soft } else { t.border },
                            )
                            .hover_fill(t.hover)
                            .child(
                                canvas_with(move |_, _| {
                                    listen(Shape::new(), look, &Voice::sample(), 100.0, 1.0, dark)
                                        .view_box(100.0, BAND_H)
                                })
                                .size(72.0, 36.0)
                                .a11y_hidden(),
                            ),
                    )
                    .child(
                        text(name)
                            .font(font(12.0, if on { 620.0 } else { 460.0 }))
                            .color(if on { t.text } else { t.muted }),
                    ),
            );
        }
        grid = grid.child(r);
    }

    page_wrap(
        "Recording Overlay & Appearance",
        "Choose from all 11 GPU-rendered voice visualizations and live overlay labels.",
        t,
    )
    .child(
        card(t)
            .gap(14.0)
            .child(section_label(t, "LIVE PREVIEW"))
            .child(preview_pill)
            .child(section_label(t, "ALL 11 OVERLAY LOOKS"))
            .child(grid)
            .child(divider(t))
            .child(setting_switch(
                t,
                "set-ov-labels",
                "Show status label & elapsed timer",
                "Display Recording indicator, elapsed time, and Stop/Cancel controls under the visualizer.",
                show_labels,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        overlay_show_labels: Some(!show_labels),
                        ..Default::default()
                    });
                },
            )),
    )
}

fn personalize_page(s: &AppState, t: &Theme) -> El {
    let tab_btn = |tab: PersonalizeTab, label: &'static str| {
        pill_button(
            t,
            format!("pers-tab-{label}"),
            label,
            None,
            s.personalize_tab == tab,
        )
        .on_press(move |s: &mut AppState| s.personalize_tab = tab)
    };

    let tabs = row()
        .gap(8.0)
        .child(tab_btn(PersonalizeTab::Dictionary, "Dictionary"))
        .child(tab_btn(PersonalizeTab::Snippets, "Snippets"))
        .child(tab_btn(PersonalizeTab::AppStyles, "App Styles"))
        .child(tab_btn(PersonalizeTab::CleanupRules, "Cleanup Rules"));

    let body = match s.personalize_tab {
        PersonalizeTab::Dictionary => {
            let mut c = card(t).gap(10.0).child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        single_line_input(
                            t,
                            "dict-phrase",
                            "Spoken phrase…",
                            &s.dict_phrase_input,
                            |s| &mut s.dict_phrase_input,
                        )
                        .grow(1.0),
                    )
                    .child(
                        single_line_input(
                            t,
                            "dict-replace",
                            "Replacement spelling…",
                            &s.dict_replace_input,
                            |s| &mut s.dict_replace_input,
                        )
                        .grow(1.0),
                    )
                    .child(
                        pill_button(t, "dict-add", "Add", Some(&icons::PLUS), true).on_press(
                            |s: &mut AppState| {
                                let phrase = s.dict_phrase_input.text.trim().to_string();
                                let repl = s.dict_replace_input.text.trim().to_string();
                                if !phrase.is_empty()
                                    && let Some(b) = s.backend.clone()
                                {
                                    b.upsert_dictionary(UiDictionaryEntryInput {
                                        id: None,
                                        phrase,
                                        replacement: repl,
                                        case_sensitive: false,
                                        notes: None,
                                    });
                                }
                            },
                        ),
                    ),
            );
            for d in &s.dictionary {
                let id = d.id.clone();
                c = c.child(
                    row()
                        .key(format!("dict-{}", d.id))
                        .w_full()
                        .px(10.0)
                        .py(8.0)
                        .radius(9.0)
                        .fill(t.field)
                        .border(1.0, t.border)
                        .center_y()
                        .justify_between()
                        .child(
                            text(format!("{}  →  {}", d.phrase, d.replacement))
                                .font(font(13.0, 500.0))
                                .color(t.text),
                        )
                        .child(
                            icon_button(
                                t,
                                format!("dict-del-{id}"),
                                "Delete",
                                &icons::TRASH,
                                t.red_text,
                                26.0,
                            )
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.delete_dictionary(id.clone());
                                }
                            }),
                        ),
                );
            }
            c
        }
        PersonalizeTab::Snippets => {
            let mut c = card(t).gap(10.0).child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        single_line_input(
                            t,
                            "snip-trig",
                            "Voice trigger…",
                            &s.snippet_trigger_input,
                            |s| &mut s.snippet_trigger_input,
                        )
                        .grow(1.0),
                    )
                    .child(
                        single_line_input(
                            t,
                            "snip-exp",
                            "Expanded text…",
                            &s.snippet_expand_input,
                            |s| &mut s.snippet_expand_input,
                        )
                        .grow(1.5),
                    )
                    .child(
                        pill_button(t, "snip-add", "Add", Some(&icons::PLUS), true).on_press(
                            |s: &mut AppState| {
                                let trigger = s.snippet_trigger_input.text.trim().to_string();
                                let expansion = s.snippet_expand_input.text.trim().to_string();
                                if !trigger.is_empty()
                                    && let Some(b) = s.backend.clone()
                                {
                                    b.upsert_snippet(UiSnippetEntryInput {
                                        allow_clipboard: false,
                                        formatted: false,
                                        id: None,
                                        trigger,
                                        expansion,
                                        category: "General".into(),
                                        enabled: true,
                                    });
                                }
                            },
                        ),
                    ),
            );
            for sn in &s.snippets {
                let id = sn.id.clone();
                c = c.child(
                    row()
                        .key(format!("snip-{}", sn.id))
                        .w_full()
                        .px(10.0)
                        .py(8.0)
                        .radius(9.0)
                        .fill(t.field)
                        .border(1.0, t.border)
                        .center_y()
                        .justify_between()
                        .child(
                            text(format!("{}  →  {}", sn.trigger, sn.expansion))
                                .font(font(13.0, 500.0))
                                .color(t.text)
                                .truncate()
                                .grow(1.0),
                        )
                        .child(
                            icon_button(
                                t,
                                format!("snip-del-{id}"),
                                "Delete",
                                &icons::TRASH,
                                t.red_text,
                                26.0,
                            )
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.delete_snippet(id.clone());
                                }
                            }),
                        ),
                );
            }
            c
        }
        PersonalizeTab::AppStyles => {
            let mut c = card(t).gap(10.0).child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        single_line_input(
                            t,
                            "style-app",
                            "App name (e.g. Slack)…",
                            &s.style_app_input,
                            |s| &mut s.style_app_input,
                        )
                        .grow(1.0),
                    )
                    .child(
                        single_line_input(
                            t,
                            "style-tone",
                            "Tone (e.g. casual, concise)…",
                            &s.style_tone_input,
                            |s| &mut s.style_tone_input,
                        )
                        .grow(1.0),
                    )
                    .child(
                        pill_button(t, "style-add", "Add", Some(&icons::PLUS), true).on_press(
                            |s: &mut AppState| {
                                let app_name = s.style_app_input.text.trim().to_string();
                                let tone = s.style_tone_input.text.trim().to_string();
                                if !app_name.is_empty()
                                    && let Some(b) = s.backend.clone()
                                {
                                    b.upsert_app_style(UiAppStyleRuleInput {
                                        id: None,
                                        app_name,
                                        category: "custom".into(),
                                        tone,
                                        custom_instruction: String::new(),
                                        enabled: true,
                                    });
                                }
                            },
                        ),
                    ),
            );
            for st in &s.app_styles {
                let id = st.id.clone();
                c = c.child(
                    row()
                        .key(format!("style-{}", st.id))
                        .w_full()
                        .px(10.0)
                        .py(8.0)
                        .radius(9.0)
                        .fill(t.field)
                        .border(1.0, t.border)
                        .center_y()
                        .justify_between()
                        .child(
                            text(format!("{} · {}", st.app_name, st.tone))
                                .font(font(13.0, 500.0))
                                .color(t.text),
                        )
                        .child(
                            icon_button(
                                t,
                                format!("style-del-{id}"),
                                "Delete",
                                &icons::TRASH,
                                t.red_text,
                                26.0,
                            )
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.delete_app_style(id.clone());
                                }
                            }),
                        ),
                );
            }
            c
        }
        PersonalizeTab::CleanupRules => {
            let mut c = card(t).gap(10.0).child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        single_line_input(
                            t,
                            "rule-name",
                            "Rule name…",
                            &s.rule_name_input,
                            |s| &mut s.rule_name_input,
                        )
                        .grow(1.0),
                    )
                    .child(
                        single_line_input(
                            t,
                            "rule-inst",
                            "Cleanup instruction…",
                            &s.rule_inst_input,
                            |s| &mut s.rule_inst_input,
                        )
                        .grow(1.5),
                    )
                    .child(
                        pill_button(t, "rule-add", "Add", Some(&icons::PLUS), true).on_press(
                            |s: &mut AppState| {
                                let name = s.rule_name_input.text.trim().to_string();
                                let instruction = s.rule_inst_input.text.trim().to_string();
                                if !name.is_empty()
                                    && let Some(b) = s.backend.clone()
                                {
                                    b.upsert_cleanup_rule(UiCleanupRuleInput {
                                        id: None,
                                        name,
                                        instruction,
                                        source: "user".into(),
                                        enabled: true,
                                    });
                                }
                            },
                        ),
                    ),
            );
            for r in &s.cleanup_rules {
                let id = r.id.clone();
                c = c.child(
                    row()
                        .key(format!("rule-{}", r.id))
                        .w_full()
                        .px(10.0)
                        .py(8.0)
                        .radius(9.0)
                        .fill(t.field)
                        .border(1.0, t.border)
                        .center_y()
                        .justify_between()
                        .child(
                            text(format!("{}: {}", r.name, r.instruction))
                                .font(font(13.0, 500.0))
                                .color(t.text)
                                .truncate()
                                .grow(1.0),
                        )
                        .child(
                            icon_button(
                                t,
                                format!("rule-del-{id}"),
                                "Delete",
                                &icons::TRASH,
                                t.red_text,
                                26.0,
                            )
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.delete_cleanup_rule(id.clone());
                                }
                            }),
                        ),
                );
            }
            c
        }
    };

    page_wrap(
        "Personalization",
        "Teach OpenWhisper your vocabulary, voice snippets, per-app tones, and cleanup rules.",
        t,
    )
    .child(tabs)
    .child(body)
}

fn meetings_walkthrough_page(s: &AppState, t: &Theme) -> El {
    let st = &s.settings;
    let auto_notes = st.meeting_auto_notes;
    let insights = st.meeting_insights_enabled;
    let recall = st.meeting_past_recall_enabled;
    let sep_eng = st.meeting_separate_engine;
    let wt_ai = st.walkthrough_ai_writeup;

    page_wrap(
        "Meetings & Walkthroughs",
        "Automatic note-taking, insights extraction, past recall, and walkthrough export defaults.",
        t,
    )
    .child(
        card(t)
            .gap(4.0)
            .child(section_label(t, "MEETING MODE"))
            .child(setting_switch(
                t,
                "set-mtg-notes",
                "Generate meeting notes automatically",
                "Produce structured notes and executive summaries when a meeting finishes.",
                auto_notes,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        meeting_auto_notes: Some(!auto_notes),
                        ..Default::default()
                    });
                },
            ))
            .child(divider(t))
            .child(setting_switch(
                t,
                "set-mtg-insights",
                "Live meeting insights & action items",
                "Extract decisions, owners, and follow-ups during live meetings.",
                insights,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        meeting_insights_enabled: Some(!insights),
                        ..Default::default()
                    });
                },
            ))
            .child(divider(t))
            .child(setting_switch(
                t,
                "set-mtg-recall",
                "Recall past meetings",
                "Allow the meeting assistant to reference related previous meetings.",
                recall,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        meeting_past_recall_enabled: Some(!recall),
                        ..Default::default()
                    });
                },
            ))
            .child(divider(t))
            .child(setting_switch(
                t,
                "set-mtg-sep",
                "Dedicated meeting speech engine",
                "Keep a separate transcription model loaded for dual-channel meetings.",
                sep_eng,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        meeting_separate_engine: Some(!sep_eng),
                        ..Default::default()
                    });
                },
            )),
    )
    .child(
        card(t)
            .gap(4.0)
            .child(section_label(t, "WALKTHROUGH CAPTURE"))
            .child(setting_switch(
                t,
                "set-wt-ai",
                "AI write-up after capture",
                "Automatically polish narrated walkthrough steps into readable documentation.",
                wt_ai,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        walkthrough_ai_writeup: Some(!wt_ai),
                        ..Default::default()
                    });
                },
            ))
            .child(divider(t))
            .child(segmented_row(
                t,
                "set-wt-fmt",
                "Default export format",
                "Primary format when exporting or copying a finished walkthrough.",
                &[("markdown", "Markdown"), ("docx", "Word"), ("pdf", "PDF")],
                &st.walkthrough_default_export,
                |s, v| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        walkthrough_default_export: Some(v.to_string()),
                        ..Default::default()
                    });
                },
            )),
    )
    .child(call_rules_card(s, t))
}

fn call_rules_card(s: &AppState, t: &Theme) -> El {
    let mut c = card(t)
        .gap(8.0)
        .child(section_label(t, "CALL DETECTION APP RULES"));
    for rule in &s.call_app_rules {
        let mut pills = row().gap(4.0);
        for (pol, lbl) in [
            ("ask", "Ask"),
            ("always_record", "Always"),
            ("dont_offer", "Never"),
        ] {
            let on = rule.policy == pol;
            let k = rule.key.clone();
            pills = pills.child(
                pill_button(t, format!("call-rule-{}-{pol}", rule.key), lbl, None, on).on_press(
                    move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.set_call_app_rule(k.clone(), pol.to_string());
                        } else if let Some(r) = s.call_app_rules.iter_mut().find(|r| r.key == k) {
                            r.policy = pol.to_string();
                        }
                    },
                ),
            );
        }
        c = c.child(
            row()
                .key(format!("call-app-{}", rule.key))
                .w_full()
                .padding(8.0)
                .center_y()
                .justify_between()
                .radius(8.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    text(rule.label.clone())
                        .font(font(13.0, 560.0))
                        .color(t.text),
                )
                .child(pills),
        );
    }
    c
}

fn automation_page(s: &AppState, t: &Theme) -> El {
    let mcp_on = s
        .server_statuses
        .as_ref()
        .is_some_and(|st| st.mcp_server.running);
    let api_on = s
        .server_statuses
        .as_ref()
        .is_some_and(|st| st.history_api.running);
    let write_tools = s.settings.mcp_allow_write_tools;
    let hook_count = s
        .hooks_state
        .as_ref()
        .map_or(0, |h| h.webhooks.len() + h.programs.len() + h.filters.len());
    let plugin_count = s.plugins_state.as_ref().map_or(0, |p| p.plugins.len());

    page_wrap(
        "Automation, MCP & Plugins",
        "Expose OpenWhisper history, meetings, and controls to local AI agents via MCP and hooks.",
        t,
    )
    .child(
        card(t)
            .gap(4.0)
            .child(section_label(t, "LOCAL AGENT SERVERS"))
            .child(setting_switch(
                t,
                "set-mcp-srv",
                "Local MCP Server",
                "Allow Claude, Codex, and MCP clients to query transcripts and control OpenWhisper.",
                mcp_on,
                move |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.set_server_enabled("mcp".into(), !mcp_on);
                    }
                },
            ))
            .child(divider(t))
            .child(setting_switch(
                t,
                "set-api-srv",
                "Local History HTTP/SSE API",
                "Serve live transcription events and search over localhost.",
                api_on,
                move |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.set_server_enabled("history_api".into(), !api_on);
                    }
                },
            ))
            .child(divider(t))
            .child(setting_switch(
                t,
                "set-mcp-write",
                "Allow MCP write & recording tools",
                "Permit connected MCP clients to start recordings, edit notes, and adjust settings.",
                write_tools,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        mcp_allow_write_tools: Some(!write_tools),
                        ..Default::default()
                    });
                },
            )),
    )
    .child(actions_manager_card(s, t))
    .child(
        card(t)
            .gap(8.0)
            .child(section_label(t, "HOOKS & PLUGINS"))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .child(text("Configured event hooks & webhooks").font(font(13.0, 500.0)).color(t.body))
                    .child(badge(format!("{hook_count} active"), t.accent_soft, t.tint)),
            )
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .child(text("Installed OpenWhisper plugins").font(font(13.0, 500.0)).color(t.body))
                    .child(badge(format!("{plugin_count} installed"), t.green_text, t.green_wash)),
            ),
    )
}

fn actions_manager_card(s: &AppState, t: &Theme) -> El {
    let mut c = card(t).gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "SAVED AUTOMATION ACTIONS"))
            .child(
                pill_button(t, "set-act-new", "New Action", Some(&icons::PLUS), true).on_press(
                    |s: &mut AppState| {
                        s.action_editor = Some(ActionEditorState::default());
                    },
                ),
            ),
    );
    if s.automation_actions.is_empty() {
        c = c.child(
            text("Create voice-triggered or hotkey-triggered webhooks, CLI programs, and AI agent handoffs.")
                .font(font(12.0, 420.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        );
    } else {
        for act in &s.automation_actions {
            let act_clone = act.clone();
            let en_id = act.id.clone();
            let en_cur = act.enabled;
            let del_id = act.id.clone();
            c = c.child(
                row()
                    .key(format!("set-act-{}", act.id))
                    .w_full()
                    .padding(10.0)
                    .gap(8.0)
                    .center_y()
                    .justify_between()
                    .radius(9.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                row()
                                    .gap(6.0)
                                    .center_y()
                                    .child(
                                        text(act.name.clone())
                                            .font(font(13.0, 620.0))
                                            .color(t.text),
                                    )
                                    .child(badge(act.kind.clone(), t.accent_soft, t.tint)),
                            )
                            .child(
                                text(act.target.clone())
                                    .font(font(11.5, 420.0))
                                    .color(t.muted)
                                    .truncate()
                                    .w_full(),
                            ),
                    )
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(switch(
                                t,
                                format!("act-en-{}", act.id),
                                "Enable action",
                                act.enabled,
                                move |s, _| {
                                    if let Some(b) = s.backend.clone() {
                                        b.set_action_enabled(en_id.clone(), !en_cur);
                                    } else if let Some(a) =
                                        s.automation_actions.iter_mut().find(|a| a.id == en_id)
                                    {
                                        a.enabled = !en_cur;
                                    }
                                },
                            ))
                            .child(
                                pill_button(
                                    t,
                                    format!("act-ed-{}", act.id),
                                    "Edit",
                                    Some(&icons::EDIT),
                                    false,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        s.action_editor = Some(edit_action_state(&act_clone));
                                    },
                                ),
                            )
                            .child(
                                icon_button(
                                    t,
                                    format!("act-del-{}", act.id),
                                    "Delete action",
                                    &icons::TRASH,
                                    t.red_text,
                                    28.0,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        if let Some(b) = s.backend.clone() {
                                            b.delete_automation_action(del_id.clone());
                                        } else {
                                            s.automation_actions.retain(|a| a.id != del_id);
                                        }
                                    },
                                ),
                            ),
                    ),
            );
        }
    }
    c
}

fn remote_page(s: &AppState, t: &Theme) -> El {
    let host_enabled = s
        .remote_status
        .as_ref()
        .is_some_and(|r| r.host_mode_enabled);
    let paired_label = s
        .settings
        .remote_paired_host
        .as_deref()
        .unwrap_or("Not paired");
    let clients = s
        .remote_status
        .as_ref()
        .map_or(0, |r| r.connected_clients.len());

    page_wrap(
        "Remote Engine",
        "Offload heavy GPU speech & AI inference to a trusted desktop host over LAN or Tailscale.",
        t,
    )
    .child(
        card(t)
            .gap(6.0)
            .child(setting_switch(
                t,
                "set-remote-host",
                "Share this computer as a Remote Engine host",
                "Accept TLS-paired speech and cleanup jobs from your other devices.",
                host_enabled,
                move |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.set_remote_host_mode(!host_enabled);
                    }
                },
            ))
            .child(divider(t))
            .child(
                row()
                    .w_full()
                    .py(6.0)
                    .justify_between()
                    .center_y()
                    .child(text("Paired host").font(font(13.0, 520.0)).color(t.text))
                    .child(badge(paired_label, t.accent_soft, t.tint)),
            )
            .child(
                row()
                    .w_full()
                    .py(6.0)
                    .justify_between()
                    .center_y()
                    .child(
                        text("Connected peer clients")
                            .font(font(13.0, 520.0))
                            .color(t.text),
                    )
                    .child(badge(format!("{clients}"), t.muted, t.field)),
            ),
    )
}

fn storage_updates_page(s: &AppState, t: &Theme) -> El {
    let st = &s.settings;
    let check_upd = st.check_for_updates;
    let dev_mode = st.developer_mode;
    let storage_mb = s.stats.storage_used_mb;

    page_wrap(
        "Storage, Backups & Updates",
        "Manage local SQLite data, encrypted backups, audio retention, and desktop updates.",
        t,
    )
    .child(
        card(t)
            .gap(10.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(section_label(t, "LOCAL STORAGE & BACKUPS"))
                    .child(badge(
                        format!("{storage_mb} MB used"),
                        t.accent_soft,
                        t.tint,
                    )),
            )
            .child(segmented_row(
                t,
                "set-retention",
                "Audio retention policy",
                "Control how long recorded WAV files are kept alongside transcripts.",
                &[
                    ("forever", "Keep All"),
                    ("count", "Max Count"),
                    ("size", "Max Size"),
                ],
                &st.retention_mode,
                |s, v| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        retention_mode: Some(v.to_string()),
                        ..Default::default()
                    });
                },
            ))
            .child(
                row()
                    .gap(8.0)
                    .child(
                        pill_button(
                            t,
                            "set-backup-now",
                            "Create Backup Archive",
                            Some(&icons::SAVE),
                            true,
                        )
                        .on_press(|s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.create_backup_now();
                            }
                        }),
                    )
                    .child(
                        pill_button(
                            t,
                            "set-open-folder",
                            "Open Data Folder",
                            Some(&icons::FOLDER),
                            false,
                        )
                        .on_press(|s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.open_data_dir();
                            }
                        }),
                    ),
            ),
    )
    .child(
        card(t)
            .gap(6.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(section_label(t, "UPDATES & DIAGNOSTICS"))
                    .child(
                        row()
                            .gap(6.0)
                            .child(
                                pill_button(
                                    t,
                                    "set-open-upd-modal",
                                    "Update Details",
                                    Some(&icons::DOWNLOAD),
                                    false,
                                )
                                .on_press(|s: &mut AppState| s.update_modal.open = true),
                            )
                            .child(
                                pill_button(
                                    t,
                                    "set-check-upd",
                                    if s.update_checking {
                                        "Checking…"
                                    } else {
                                        "Check for Updates"
                                    },
                                    Some(&icons::REFRESH),
                                    false,
                                )
                                .on_press(|s: &mut AppState| {
                                    s.update_modal.open = true;
                                    if let Some(b) = s.backend.clone() {
                                        s.update_checking = true;
                                        b.check_for_updates();
                                    }
                                }),
                            ),
                    ),
            )
            .child(setting_switch(
                t,
                "set-upd-auto",
                "Check for updates automatically",
                "Notify when a new signed OpenWhisper release is published.",
                check_upd,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        check_for_updates: Some(!check_upd),
                        ..Default::default()
                    });
                },
            ))
            .child(divider(t))
            .child(setting_switch(
                t,
                "set-dev-mode",
                "Developer diagnostics mode",
                "Show detailed timings, raw model diagnostics, and verbose logs.",
                dev_mode,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        developer_mode: Some(!dev_mode),
                        ..Default::default()
                    });
                },
            )),
    )
    .child(components_manager_card(s, t))
}

fn components_manager_card(s: &AppState, t: &Theme) -> El {
    let mut c = card(t)
        .gap(8.0)
        .child(section_label(t, "RUNTIME COMPONENTS & MODELS"));
    if let Some(msg) = &s.remote_extra.gpu_crash_offer_message {
        c = c.child(
            row()
                .w_full()
                .padding(10.0)
                .gap(8.0)
                .center_y()
                .justify_between()
                .radius(9.0)
                .fill(t.amber_wash)
                .border(1.0, t.amber.alpha(0.5))
                .child(
                    text(msg.clone())
                        .font(font(12.0, 500.0))
                        .color(t.amber_text)
                        .wrap()
                        .grow(1.0),
                )
                .child(
                    pill_button(t, "gpu-fallback-cpu", "Switch to CPU", None, true).on_press(
                        |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.dismiss_gpu_crash_offer(true);
                            } else {
                                s.remote_extra.gpu_crash_offer_message = None;
                            }
                        },
                    ),
                ),
        );
    }
    for comp in &s.remote_extra.components {
        let installed = comp.status == "installed";
        let cid = comp.id.clone();
        let mb = comp.size_bytes / (1024 * 1024);
        c = c.child(
            row()
                .key(format!("comp-{}", comp.id))
                .w_full()
                .padding(10.0)
                .center_y()
                .justify_between()
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(
                                    text(comp.name.clone())
                                        .font(font(13.0, 600.0))
                                        .color(t.text),
                                )
                                .child(badge(format!("{mb} MB"), t.muted, t.surface)),
                        )
                        .child(
                            text(comp.detail.clone())
                                .font(font(11.5, 420.0))
                                .color(t.muted)
                                .truncate()
                                .w_full(),
                        ),
                )
                .child(if installed {
                    danger_button(
                        t,
                        format!("comp-rm-{}", comp.id),
                        "Remove",
                        Some(&icons::TRASH),
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.remove_component(cid.clone());
                        }
                    })
                } else {
                    pill_button(
                        t,
                        format!("comp-dl-{}", comp.id),
                        "Download",
                        Some(&icons::DOWNLOAD),
                        true,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.download_component(cid.clone());
                        }
                    })
                }),
        );
    }
    c
}
