//! Full categorized & searchable OpenWhisper Settings dialog wired directly to `AppController`.
//! Covers Settings Home visual tile grid + all 9 categories: General, Audio & Speech, AI & Cleanup
//! (with Cleanup Runner & Installed Agent Consent, Verify API Key, and Profile Live Trial),
//! Overlay & Look (all 11 looks with live GPU preview), Personalize (Dictionary with starring /
//! Snippets / App Styles / Cleanup Rules / Text Transforms CRUD), Meetings & Guide,
//! Automation & MCP (Actions / Hooks / Plugins / MCP setup preview & copy), Remote Engine
//! (including `remote_panels::settings_extra_cards`), and Storage, Backups & Updates.

use crate::app_models::{HotkeyCaptureState, ProfileEditorState};
use crate::icons;
use crate::looks::{ALL_LOOKS, BAND_H, listen};
use crate::pages::extra_modals::edit_profile_state;
use crate::pages::settings_automate;
use crate::state::{
    AppState, DropdownMenu, OVERLAY_PILL_W, PersonalizeTab, SettingsGroup, ToastTone,
};
use crate::state_settings::{AutomateTab, BindingHotkeyModalState, ProfileTrialState, StorageTab};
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
use ow_platform::hotkeys::ConflictKind;
use rune::tok::motion;
use rune::{
    Color, El, Icon, ScrollSpec, Shape, TextEdit, Tx, canvas_live, canvas_with, col, el, icon, row,
    text, text_input,
};

#[must_use]
pub fn modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let wide = w >= 780.0;
    let dw = (w - 48.0).min(1020.0);
    let dh = (h - 48.0).min(700.0);

    let section = if !s.settings_query.text.trim().is_empty() {
        "search"
    } else if s.set_deep.show_home {
        "home"
    } else {
        s.settings_group.label()
    };
    let content = scroll_area(
        format!("settings-body-{section}"),
        settings_page_content(s, t, wide),
    );

    let body = if wide {
        row()
            .w_full()
            .h_full()
            .child(settings_nav(s, t))
            .child(el().w(1.0).h_full().fill(t.border))
            .child(content.grow(1.0).min_w(0.0).h_full())
    } else {
        col()
            .w_full()
            .h_full()
            .child(
                col()
                    .w_full()
                    .px(12.0)
                    .pt(10.0)
                    .child(settings_search(s, t)),
            )
            .child(compact_nav_strip(s, t))
            .child(divider(t))
            .child(content.grow(1.0).min_h(0.0).w_full())
    };

    modal_shell(
        t,
        "settings-dialog",
        "Settings",
        (dw, dh),
        |s, _| {
            s.settings_open = false;
            if let Some(b) = s.backend.clone() {
                b.set_hotkey_capture(false);
            }
        },
        body,
    )
}

fn settings_search(s: &AppState, t: &Theme) -> El {
    search_field(
        t,
        "settings-search",
        "Search settings… (Ctrl+K)",
        &s.settings_query,
        |s| &mut s.settings_query,
        Some(|s, _| s.settings_query = TextEdit::new("")),
    )
}

fn settings_nav(s: &AppState, t: &Theme) -> El {
    let list = col()
        .w(244.0)
        .h_full()
        .fill(t.rail)
        .py(12.0)
        .gap(6.0)
        .child(col().w_full().px(12.0).child(settings_search(s, t)));
    // The side padding belongs to the scroll area, not its parent: a row flush with the clip edge
    // loses its left border when display scaling puts that edge between two pixels.
    let mut items = col()
        .key("settings-nav-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(12.0)
        .pt(4.0)
        .pb(16.0)
        .gap(3.0)
        .scroll(ScrollSpec::default());

    // Settings Home landing tile
    let home_on = s.set_deep.show_home;
    let mut home_btn = row()
        .key("set-nav-home")
        .role("tab")
        .label("Home")
        .a11y_selected(home_on)
        .focusable(true)
        .w_full()
        .h(34.0)
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(9.0)
        .fill(if home_on { t.tint } else { t.rail })
        .on_press(|s: &mut AppState| {
            s.settings_query = TextEdit::new("");
            s.set_deep.show_home = true;
            if let Some(b) = s.backend.clone() {
                b.refresh_settings_deep_all(s.set_deep.mcp_format.setup_kind());
            }
        });
    if !home_on {
        home_btn = home_btn.hover_fill(t.hover);
    } else {
        home_btn = home_btn.border(1.0, t.accent.alpha(0.55));
    }
    items = items
        .child(
            home_btn
                .child(icon(&icons::HOUSE, 15.0).color(t.icon_blue))
                .child(
                    text("Home")
                        .font(font(12.5, if home_on { 620.0 } else { 480.0 }))
                        .color(if home_on { t.text } else { t.muted }),
                ),
        )
        .child(el().w_full().h(1.0).my(3.0).fill(t.border));

    // 6 collapsible settings chapters with live summary captions
    let chapters: [(&'static str, String, &'static [SettingsGroup]); 6] = [
        (
            "Dictation",
            if s.settings.cleanup_enabled {
                format!("Cleanup: {}", s.settings.cleanup_provider)
            } else {
                "Plain dictation".into()
            },
            &[
                SettingsGroup::General,
                SettingsGroup::AudioSpeech,
                SettingsGroup::AiCleanup,
            ],
        ),
        (
            "Personalize",
            format!(
                "{} words · {} rules",
                s.dictionary.len(),
                s.cleanup_rules.len()
            ),
            &[SettingsGroup::Personalize],
        ),
        (
            "Meeting Mode",
            if s.settings.meeting_auto_notes {
                "Auto notes on".into()
            } else {
                "Transcript only".into()
            },
            &[SettingsGroup::MeetingsWalkthrough],
        ),
        (
            "Automate",
            format!("{} actions", s.automation_actions.len()),
            &[SettingsGroup::Automation],
        ),
        (
            "Remote & Sharing",
            if s.remote_status
                .as_ref()
                .is_some_and(|r| r.host_mode_enabled)
            {
                "Hosting active".into()
            } else if let Some(h) = &s.settings.remote_paired_host {
                format!("Paired: {h}")
            } else {
                "Local only".into()
            },
            &[SettingsGroup::Remote],
        ),
        (
            "App & Storage",
            format!("{} · {}%", s.settings.theme_mode, s.settings.font_scale),
            &[
                SettingsGroup::Appearance,
                SettingsGroup::StorageUpdates,
                SettingsGroup::Developer,
            ],
        ),
    ];

    for (chap_title, caption, groups) in chapters {
        let collapsed = s.set_deep.collapsed_chapters.contains(chap_title);
        items = items.child(
            row()
                .key(format!("set-chap-{chap_title}"))
                .role("button")
                .label(format!("Toggle {chap_title} chapter"))
                .focusable(true)
                .w_full()
                .px(8.0)
                .py(5.0)
                .mt(4.0)
                .center_y()
                .justify_between()
                .radius(6.0)
                .hover_fill(t.hover)
                .on_press(move |s: &mut AppState| {
                    if !s.set_deep.collapsed_chapters.remove(chap_title) {
                        s.set_deep.collapsed_chapters.insert(chap_title);
                    }
                })
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text(chap_title.to_ascii_uppercase())
                                .font(font(10.0, 700.0))
                                .color(t.faint),
                        )
                        .child(
                            text(caption)
                                .font(font(10.5, 440.0))
                                .color(t.muted)
                                .truncate(),
                        ),
                )
                .child(
                    icon(
                        if collapsed {
                            &icons::CHEVRON_RIGHT
                        } else {
                            &icons::CHEVRON_DOWN
                        },
                        12.0,
                    )
                    .color(t.faint),
                ),
        );

        if !collapsed {
            for &group in groups {
                let on = !s.set_deep.show_home && s.settings_group == group;
                let mark = group_icon(group);
                let mut btn = row()
                    .key(format!("set-nav-{}", group.label()))
                    .role("tab")
                    .label(group.label())
                    .a11y_selected(on)
                    .focusable(true)
                    .w_full()
                    .h(34.0)
                    .px(10.0)
                    .gap(10.0)
                    .center_y()
                    .radius(9.0)
                    .fill(if on { t.tint } else { t.rail })
                    .on_press(move |s: &mut AppState| {
                        open_group(s, group);
                    });
                if !on {
                    btn = btn.hover_fill(t.hover);
                } else {
                    btn = btn.border(1.0, t.accent.alpha(0.55));
                }
                items = items.child(
                    btn.child(icon(mark, 15.0).color(icons::tint(
                        t,
                        mark,
                        if on { t.accent_soft } else { t.muted },
                    )))
                    .child(
                        text(group.label())
                            .font(font(12.4, if on { 600.0 } else { 470.0 }))
                            .color(if on { t.text } else { t.muted })
                            .truncate(),
                    ),
                );
            }
        }
    }

    list.child(items).child(
        col().w_full().px(12.0).child(
            pill_button(
                t,
                "set-nav-updates",
                "Software Updates",
                Some(&icons::DOWNLOAD),
                false,
            )
            .on_press(AppState::check_for_updates),
        ),
    )
}

fn compact_nav_strip(s: &AppState, t: &Theme) -> El {
    let mut strip = row()
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(6.0)
        .fill(t.rail)
        .key("settings-tabs")
        .scroll_x()
        .scroll_mouse_drag(true)
        .child(
            pill_button(
                t,
                "cnav-home",
                "Home",
                Some(&icons::HOUSE),
                s.set_deep.show_home,
            )
            .on_press(|s: &mut AppState| {
                s.settings_query = TextEdit::new("");
                s.set_deep.show_home = true;
            }),
        );
    for group in SettingsGroup::ALL {
        let on = !s.set_deep.show_home && s.settings_group == group;
        strip = strip.child(
            pill_button(
                t,
                format!("cnav-{}", group.label()),
                group.label(),
                None,
                on,
            )
            .on_press(move |s: &mut AppState| {
                open_group(s, group);
            }),
        );
    }
    strip
}

pub(crate) fn open_group(s: &mut AppState, group: SettingsGroup) {
    if s.window_mode != crate::app_models::WindowMode::Normal {
        s.switch_window_mode(crate::app_models::WindowMode::Normal);
    }
    s.settings_query = TextEdit::new("");
    s.settings_open = true;
    s.set_deep.show_home = false;
    s.settings_group = group;
    s.menu = None;
    refresh_on_group_enter(s, group);
}

fn refresh_on_group_enter(s: &mut AppState, group: SettingsGroup) {
    let Some(b) = s.backend.clone() else {
        return;
    };
    match group {
        SettingsGroup::General => {
            b.list_transforms();
            b.action_library();
        }
        SettingsGroup::AudioSpeech => {
            b.refresh_models_and_runtime();
            b.list_custom_speech_models();
            b.refresh_download_profiles();
        }
        SettingsGroup::AiCleanup => {
            s.set_deep
                .sync_runner_from_settings(&s.settings.cleanup_provider, &s.settings.cleanup_model);
            b.list_text_endpoints();
            b.refresh_fast_judge();
        }
        SettingsGroup::Personalize => {
            b.list_transforms();
            b.refresh_core_settings();
            b.refresh_snippet_hints(
                s.snippet_trigger_input.text.clone(),
                s.snippet_expand_input.text.clone(),
            );
        }
        SettingsGroup::Automation => {
            b.action_library();
            b.get_hooks();
            b.get_plugins();
            b.refresh_core_settings();
            b.preview_mcp_setup(s.set_deep.mcp_format.setup_kind());
            b.refresh_mcp_connections();
        }
        SettingsGroup::Remote => {
            b.refresh_remote_settings_bundle(s.settings.remote_paired_host.is_some());
        }
        SettingsGroup::StorageUpdates => {
            b.get_app_info();
            b.refresh_save_folders();
            b.refresh_backup_deep();
            b.refresh_components();
        }
        SettingsGroup::Developer => b.refresh_core_settings(),
        _ => {}
    }
}

fn group_icon(g: SettingsGroup) -> &'static Icon {
    match g {
        SettingsGroup::General => &icons::SLIDERS_HORIZONTAL,
        SettingsGroup::AudioSpeech => &icons::MIC,
        SettingsGroup::AiCleanup => &icons::WAND_SPARKLES,
        SettingsGroup::Appearance => &icons::PALETTE,
        SettingsGroup::Personalize => &icons::BOOK,
        SettingsGroup::MeetingsWalkthrough => &icons::USERS,
        SettingsGroup::Automation => &icons::ZAP,
        SettingsGroup::Remote => &icons::SERVER,
        SettingsGroup::StorageUpdates => &icons::HARD_DRIVE,
        SettingsGroup::Developer => &icons::BUG,
    }
}

fn settings_page_content(s: &AppState, t: &Theme, wide: bool) -> El {
    let q = s.settings_query.text.trim().to_ascii_lowercase();
    if !q.is_empty() {
        return search_results_view(s, t, &q);
    }
    if s.set_deep.show_home {
        return settings_automate::settings_home_page(s, t, wide);
    }
    match s.settings_group {
        SettingsGroup::General => general_page(s, t),
        SettingsGroup::AudioSpeech => audio_speech_page(s, t),
        SettingsGroup::AiCleanup => ai_cleanup_page(s, t),
        SettingsGroup::Appearance => appearance_page(s, t, wide),
        SettingsGroup::Personalize => personalize_page(s, t),
        SettingsGroup::MeetingsWalkthrough => meetings_walkthrough_page(s, t),
        SettingsGroup::Automation => settings_automate::automation_deep_page(s, t, wide),
        SettingsGroup::Remote => remote_page(s, t),
        SettingsGroup::StorageUpdates => storage_updates_page(s, t, wide),
        SettingsGroup::Developer => developer_page(s, t),
    }
}

struct SearchJump {
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    keywords: &'static str,
    group: SettingsGroup,
    icon: &'static Icon,
    on_jump: fn(&mut AppState),
}

fn search_results_view(s: &AppState, t: &Theme, q: &str) -> El {
    let entries: &[SearchJump] = &[
        SearchJump {
            id: "home",
            title: "Settings Home",
            subtitle: "Overview tiles, privacy summary, quick toggles",
            keywords: "home overview privacy summary quick setup",
            group: SettingsGroup::General,
            icon: &icons::HOUSE,
            on_jump: |s| s.set_deep.show_home = true,
        },
        SearchJump {
            id: "general",
            title: "General & Global Hotkeys",
            subtitle: "Auto-paste, clipboard, tray, launch at login, global & binding shortcuts, theme",
            keywords: "general auto paste clipboard tray startup login hotkey shortcut binding theme dark light",
            group: SettingsGroup::General,
            icon: &icons::SLIDERS_HORIZONTAL,
            on_jump: |s| {
                s.set_deep.show_home = false;
                s.settings_group = SettingsGroup::General;
            },
        },
        SearchJump {
            id: "audio",
            title: "Audio & Speech Engine",
            subtitle: "Local ASR models (Parakeet / Whisper), GPU/CPU compute, mic, VAD, streaming",
            keywords: "audio mic microphone speech model parakeet whisper gpu cuda cpu vad streaming noise echo",
            group: SettingsGroup::AudioSpeech,
            icon: &icons::MIC,
            on_jump: |s| {
                s.set_deep.show_home = false;
                s.settings_group = SettingsGroup::AudioSpeech;
            },
        },
        SearchJump {
            id: "ai",
            title: "AI Cleanup, Runners & API Keys",
            subtitle: "Cleanup runner switcher, installed CLI agents, API key verify, custom prompt, profile trial",
            keywords: "ai cleanup llm openai anthropic gemini ollama api key verify prompt agent runner profile try",
            group: SettingsGroup::AiCleanup,
            icon: &icons::WAND_SPARKLES,
            on_jump: |s| {
                s.set_deep.show_home = false;
                s.settings_group = SettingsGroup::AiCleanup;
            },
        },
        SearchJump {
            id: "appearance",
            title: "Overlay & Look",
            subtitle: "All 11 GPU voice visualizations and live overlay labels",
            keywords: "overlay look bars ribbon wave aurora pulse dots fish glow fizz preview appearance",
            group: SettingsGroup::Appearance,
            icon: &icons::PALETTE,
            on_jump: |s| {
                s.set_deep.show_home = false;
                s.settings_group = SettingsGroup::Appearance;
            },
        },
        SearchJump {
            id: "dict",
            title: "Personalize → Dictionary",
            subtitle: "Custom spellings, starred priority words, speech steering",
            keywords: "personalize dictionary vocabulary star prioritize spelling word",
            group: SettingsGroup::Personalize,
            icon: &icons::BOOK,
            on_jump: |s| {
                s.set_deep.show_home = false;
                s.set_deep.personalize_transforms_tab = false;
                s.settings_group = SettingsGroup::Personalize;
                s.personalize_tab = PersonalizeTab::Dictionary;
            },
        },
        SearchJump {
            id: "snippets",
            title: "Personalize → Snippets",
            subtitle: "Voice-triggered text expansions",
            keywords: "personalize snippet expand trigger template",
            group: SettingsGroup::Personalize,
            icon: &icons::TEXT_PLUS,
            on_jump: |s| {
                s.set_deep.show_home = false;
                s.set_deep.personalize_transforms_tab = false;
                s.settings_group = SettingsGroup::Personalize;
                s.personalize_tab = PersonalizeTab::Snippets;
            },
        },
        SearchJump {
            id: "styles",
            title: "Personalize → App Styles & Cleanup Rules",
            subtitle: "Per-app tone overrides and learned cleanup rules",
            keywords: "personalize app style tone cleanup rule learned",
            group: SettingsGroup::Personalize,
            icon: &icons::PALETTE,
            on_jump: |s| {
                s.set_deep.show_home = false;
                s.set_deep.personalize_transforms_tab = false;
                s.settings_group = SettingsGroup::Personalize;
                s.personalize_tab = PersonalizeTab::AppStyles;
            },
        },
        SearchJump {
            id: "transforms",
            title: "Personalize → Text Transforms & Command Mode",
            subtitle: "Saved selection rewrites with dedicated shortcuts",
            keywords: "personalize transform command mode rewrite selection polish concise grammar",
            group: SettingsGroup::Personalize,
            icon: &icons::WAND_SPARKLES,
            on_jump: |s| {
                s.set_deep.show_home = false;
                s.set_deep.personalize_transforms_tab = true;
                s.settings_group = SettingsGroup::Personalize;
            },
        },
        SearchJump {
            id: "actions",
            title: "Automation → Actions Library & Live Trial",
            subtitle: "Agent hotkey, presets gallery, webhooks, program actions, signing secret, voice routing",
            keywords: "automation action preset agent webhook program trial secret route voice",
            group: SettingsGroup::Automation,
            icon: &icons::ZAP,
            on_jump: |s| {
                s.set_deep.show_home = false;
                s.settings_group = SettingsGroup::Automation;
                s.set_deep.automate_tab = AutomateTab::Actions;
            },
        },
        SearchJump {
            id: "hooks",
            title: "Automation → Event Hooks & Text Filters",
            subtitle: "Signed webhooks, program hooks, before/after cleanup text filters",
            keywords: "automation hook webhook program filter event secret test",
            group: SettingsGroup::Automation,
            icon: &icons::TERMINAL,
            on_jump: |s| {
                s.set_deep.show_home = false;
                s.settings_group = SettingsGroup::Automation;
                s.set_deep.automate_tab = AutomateTab::Hooks;
            },
        },
        SearchJump {
            id: "plugins",
            title: "Automation → Python Plugins",
            subtitle: "Install from GitHub or local .py file, inspect code & options, disable all",
            keywords: "automation plugin python github local file trust options",
            group: SettingsGroup::Automation,
            icon: &icons::LAYOUT_GRID,
            on_jump: |s| {
                s.set_deep.show_home = false;
                s.settings_group = SettingsGroup::Automation;
                s.set_deep.automate_tab = AutomateTab::Plugins;
            },
        },
        SearchJump {
            id: "mcp",
            title: "Automation → API & MCP Setup",
            subtitle: "Local MCP server, Claude Desktop / Cursor / Windsurf / ChatGPT setup preview & copy, permissions",
            keywords: "automation mcp server claude cursor windsurf chatgpt json token api sse permissions",
            group: SettingsGroup::Automation,
            icon: &icons::SERVER,
            on_jump: |s| {
                s.set_deep.show_home = false;
                s.settings_group = SettingsGroup::Automation;
                s.set_deep.automate_tab = AutomateTab::Mcp;
            },
        },
        SearchJump {
            id: "meetings",
            title: "Meetings & Walkthroughs",
            subtitle: "Auto notes, live insights, call detection rules, walkthrough export",
            keywords: "meeting notes insights recall call zoom teams walkthrough export pdf docx markdown",
            group: SettingsGroup::MeetingsWalkthrough,
            icon: &icons::USERS,
            on_jump: |s| {
                s.set_deep.show_home = false;
                s.settings_group = SettingsGroup::MeetingsWalkthrough;
            },
        },
        SearchJump {
            id: "remote",
            title: "Remote Engine",
            subtitle: "Host sharing, LAN / Tailscale pairing, peer clients, routes",
            keywords: "remote host engine pair tailscale lan client sharing invite",
            group: SettingsGroup::Remote,
            icon: &icons::SERVER,
            on_jump: |s| {
                s.set_deep.show_home = false;
                s.settings_group = SettingsGroup::Remote;
            },
        },
        SearchJump {
            id: "storage",
            title: "Storage, Save Folders & Backups",
            subtitle: "Folder pickers, scheduled backups, calendar, inspect & stage restore, import, reset settings",
            keywords: "storage folder recordings meetings captures backup schedule calendar restore inspect import reset logs",
            group: SettingsGroup::StorageUpdates,
            icon: &icons::HARD_DRIVE,
            on_jump: |s| {
                s.set_deep.show_home = false;
                s.settings_group = SettingsGroup::StorageUpdates;
                s.set_deep.storage_tab = StorageTab::StorageBackups;
            },
        },
        SearchJump {
            id: "updates",
            title: "Updates, About, Diagnostics & Runtime Components",
            subtitle: "App version, platform/arch, resolved paths, updates, developer logs, speech runtimes",
            keywords: "update about app info version platform arch paths data config diagnostics developer logs component download runtime",
            group: SettingsGroup::StorageUpdates,
            icon: &icons::DOWNLOAD,
            on_jump: |s| {
                s.set_deep.show_home = false;
                s.settings_group = SettingsGroup::StorageUpdates;
                s.set_deep.storage_tab = StorageTab::UpdatesRuntime;
            },
        },
        SearchJump {
            id: "developer",
            title: "Developer options",
            subtitle: "Developer mode, capture RustyWhisper's own windows, demo meeting, re-transcription guard",
            keywords: "developer options mode advanced debug diagnostics capture own windows walkthrough itself demo meeting re-transcription schema",
            group: SettingsGroup::Developer,
            icon: &icons::BUG,
            on_jump: |s| {
                s.set_deep.show_home = false;
                s.settings_group = SettingsGroup::Developer;
            },
        },
    ];

    let mut out = col()
        .key("settings-search-results")
        .w_full()
        .padding(22.0)
        .gap(10.0)
        .child(
            text(format!("Matching settings for \"{q}\""))
                .font(font(16.0, 650.0))
                .color(t.text),
        );

    let mut matched = false;
    for entry in entries {
        if entry.keywords.contains(q)
            || entry.title.to_ascii_lowercase().contains(q)
            || entry.subtitle.to_ascii_lowercase().contains(q)
        {
            matched = true;
            let jump = entry.on_jump;
            let grp = entry.group;
            out = out.child(
                row()
                    .key(format!("sfind-{}", entry.id))
                    .role("button")
                    .label(entry.title)
                    .focusable(true)
                    .w_full()
                    .padding(13.0)
                    .radius(12.0)
                    .fill(t.surface)
                    .border(1.0, t.border)
                    .hover_fill(t.hover)
                    .center_y()
                    .justify_between()
                    .on_press(move |s: &mut AppState| {
                        jump(s);
                        s.settings_query = TextEdit::new("");
                        refresh_on_group_enter(s, grp);
                    })
                    .child(
                        row()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(10.0)
                            .center_y()
                            .child(icon(entry.icon, 16.0).color(icons::tint(
                                t,
                                entry.icon,
                                t.accent_soft,
                            )))
                            .child(
                                col()
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .gap(2.0)
                                    .child(text(entry.title).font(font(13.5, 620.0)).color(t.text))
                                    .child(
                                        text(entry.subtitle)
                                            .font(font(11.5, 420.0))
                                            .color(t.muted)
                                            .truncate()
                                            .w_full(),
                                    ),
                            ),
                    )
                    .child(icon(&icons::CHEVRON_RIGHT, 15.0).color(t.muted)),
            );
        }
    }

    // Dynamic fuzzy hits across Speech Models, Cleanup Profiles, and Automation Actions
    for m in &s.models {
        if m.name.to_ascii_lowercase().contains(q)
            || m.id.to_ascii_lowercase().contains(q)
            || m.family.to_ascii_lowercase().contains(q)
        {
            matched = true;
            out = out.child(
                row()
                    .key(format!("sfind-mod-{}", m.id))
                    .role("button")
                    .label(m.name.clone())
                    .focusable(true)
                    .w_full()
                    .padding(11.0)
                    .radius(10.0)
                    .fill(t.surface)
                    .border(1.0, t.border)
                    .hover_fill(t.hover)
                    .center_y()
                    .justify_between()
                    .on_press(|s: &mut AppState| {
                        s.set_deep.show_home = false;
                        s.settings_group = SettingsGroup::AudioSpeech;
                        s.settings_query = TextEdit::new("");
                        refresh_on_group_enter(s, SettingsGroup::AudioSpeech);
                    })
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(badge("Model", t.accent_soft, t.tint))
                            .child(text(m.name.clone()).font(font(13.0, 600.0)).color(t.text)),
                    )
                    .child(icon(&icons::CHEVRON_RIGHT, 14.0).color(t.muted)),
            );
        }
    }
    for p in &s.profiles {
        if p.name.to_ascii_lowercase().contains(q)
            || p.instructions.to_ascii_lowercase().contains(q)
        {
            matched = true;
            let ep = p.clone();
            out = out.child(
                row()
                    .key(format!("sfind-prof-{}", p.id))
                    .role("button")
                    .label(p.name.clone())
                    .focusable(true)
                    .w_full()
                    .padding(11.0)
                    .radius(10.0)
                    .fill(t.surface)
                    .border(1.0, t.border)
                    .hover_fill(t.hover)
                    .center_y()
                    .justify_between()
                    .on_press(move |s: &mut AppState| {
                        s.settings_query = TextEdit::new("");
                        s.profile_editor = Some(edit_profile_state(&ep));
                    })
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(badge("Profile", t.purple_text, t.purple_wash))
                            .child(text(p.name.clone()).font(font(13.0, 600.0)).color(t.text)),
                    )
                    .child(icon(&icons::CHEVRON_RIGHT, 14.0).color(t.muted)),
            );
        }
    }
    for act in &s.automation_actions {
        if act.name.to_ascii_lowercase().contains(q)
            || act.voice_trigger.to_ascii_lowercase().contains(q)
        {
            matched = true;
            out = out.child(
                row()
                    .key(format!("sfind-act-{}", act.id))
                    .role("button")
                    .label(act.name.clone())
                    .focusable(true)
                    .w_full()
                    .padding(11.0)
                    .radius(10.0)
                    .fill(t.surface)
                    .border(1.0, t.border)
                    .hover_fill(t.hover)
                    .center_y()
                    .justify_between()
                    .on_press(|s: &mut AppState| {
                        s.set_deep.show_home = false;
                        s.settings_group = SettingsGroup::Automation;
                        s.set_deep.automate_tab = AutomateTab::Actions;
                        s.settings_query = TextEdit::new("");
                        refresh_on_group_enter(s, SettingsGroup::Automation);
                    })
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(badge("Action", t.amber_text, t.amber_wash))
                            .child(text(act.name.clone()).font(font(13.0, 600.0)).color(t.text)),
                    )
                    .child(icon(&icons::CHEVRON_RIGHT, 14.0).color(t.muted)),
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
    let hands_free_latch = st.hands_free_latch;

    page_wrap(
        "General",
        "Dictation delivery, global & binding hotkeys, window behavior, and theme.",
        t,
    )
    .child(
        card(t)
            .gap(4.0)
            .child(section_label(t, "Delivery & clipboard"))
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
            .child(section_label(t, "Trigger & desktop"))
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
                "set-hf-latch",
                "Hands-free latch in Push-to-Talk",
                "Double-tap or press Space while holding Push-to-Talk to lock recording hands-free.",
                hands_free_latch,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        hands_free_latch: Some(!hands_free_latch),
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
                "Keep RustyWhisper ready in the background when you close the main window.",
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
                "Start RustyWhisper automatically when you sign in.",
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
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .gap(6.0)
                    .child(section_label(t, "Global shortcuts (click to rebind)"))
                    .child(
                        row()
                            .gap(6.0)
                            .child(
                                pill_button(
                                    t,
                                    "set-hk-check",
                                    "Check Record Key",
                                    Some(&icons::ZAP),
                                    false,
                                )
                                .h(26.0)
                                .px(8.0)
                                .on_press(|s: &mut AppState, tx: &mut Tx| {
                                    if let Some(b) = s.backend.clone() {
                                        b.check_record_shortcut();
                                        s.toast(
                                            "Press your record hotkey now (10s window)…",
                                            ToastTone::Info,
                                            tx,
                                        );
                                    }
                                }),
                            )
                            .child(
                                pill_button(
                                    t,
                                    "set-hk-reset",
                                    "Reset Defaults",
                                    Some(&icons::REFRESH),
                                    false,
                                )
                                .h(26.0)
                                .px(8.0)
                                .on_press(|s: &mut AppState, tx: &mut Tx| {
                                    if let Some(b) = s.backend.clone() {
                                        b.reset_hotkeys_to_defaults();
                                        s.toast(
                                            "Reset global shortcuts to defaults",
                                            ToastTone::Info,
                                            tx,
                                        );
                                    }
                                }),
                            ),
                    ),
            )
            .child(shortcut_line(
                t,
                "recordToggleHotkey",
                "Toggle Dictation",
                &st.record_toggle_hotkey,
            ))
            .child(shortcut_line(
                t,
                "cancelHotkey",
                "Cancel Recording",
                &st.cancel_hotkey,
            ))
            .child(shortcut_line(
                t,
                "commandModeHotkey",
                "Command Mode",
                &st.command_mode_hotkey,
            ))
            .child(shortcut_line(
                t,
                "routeByVoiceHotkey",
                "Route by Voice",
                &st.route_by_voice_hotkey,
            ))
            .child(shortcut_line(
                t,
                "pasteOriginalHotkey",
                "Paste Original Raw Transcript",
                &st.paste_original_hotkey,
            ))
            .child(shortcut_line(
                t,
                "switchLanguageHotkey",
                "Switch Dictation Language",
                &st.switch_language_hotkey,
            ))
            .child(shortcut_line(
                t,
                "minimizeTrayHotkey",
                "Hide / Show Window",
                &st.minimize_tray_hotkey,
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
    .child(binding_shortcuts_card(s, t))
}

fn binding_shortcuts_card(s: &AppState, t: &Theme) -> El {
    let mut c = card(t)
        .gap(8.0)
        .child(section_label(t, "Profile, transform & action shortcuts"));

    for p in &s.profiles {
        c = c.child(binding_shortcut_row(
            t,
            ConflictKind::Profile,
            format!("prof-{}", p.id),
            p.id.clone(),
            format!("Profile · {}", p.name),
            &p.hotkey,
        ));
    }
    for tr in &s.set_deep.transforms {
        c = c.child(binding_shortcut_row(
            t,
            ConflictKind::Transform,
            format!("tr-{}", tr.id),
            tr.id.clone(),
            format!("Transform · {}", tr.name),
            &tr.hotkey,
        ));
    }
    for act in &s.automation_actions {
        c = c.child(binding_shortcut_row(
            t,
            ConflictKind::Action,
            format!("act-{}", act.id),
            act.id.clone(),
            format!("Action · {}", act.name),
            act.hotkey.as_deref().unwrap_or(""),
        ));
    }
    c
}

fn binding_shortcut_row(
    t: &Theme,
    kind: ConflictKind,
    key_id: String,
    item_id: String,
    label: String,
    hotkey: &str,
) -> El {
    let hk_cur = hotkey.to_string();
    let lbl_open = label.clone();
    row()
        .key(format!("bind-hk-{key_id}"))
        .w_full()
        .center_y()
        .justify_between()
        .child(text(label).font(font(12.5, 480.0)).color(t.body).truncate())
        .child(
            row()
                .key(format!("bind-btn-{key_id}"))
                .role("button")
                .label(format!("Bind shortcut for {lbl_open}"))
                .focusable(true)
                .px(10.0)
                .h(26.0)
                .gap(6.0)
                .center()
                .radius(7.0)
                .fill(t.field)
                .border(1.0, t.border)
                .hover_fill(t.hover)
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.set_hotkey_capture(true);
                    }
                    s.set_deep.binding_hotkey_modal = Some(BindingHotkeyModalState {
                        kind,
                        id: item_id.clone(),
                        label: lbl_open.clone(),
                        input: TextEdit::new(&hk_cur),
                        error: None,
                        saving: false,
                    });
                })
                .child(icon(&icons::KEYBOARD, 12.0).color(t.icon_green))
                .child(
                    text(if hotkey.is_empty() { "Unbound" } else { hotkey })
                        .font(font(11.5, 580.0))
                        .color(if hotkey.is_empty() { t.faint } else { t.text }),
                ),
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
                    if let Some(b) = s.backend.clone() {
                        b.set_hotkey_capture(true);
                    }
                    s.hotkey_capture = Some(HotkeyCaptureState {
                        field_key: field_key.to_string(),
                        field_label: label.to_string(),
                        candidate: cur.clone(),
                        conflict: None,
                    });
                })
                .child(icon(&icons::KEYBOARD, 12.0).color(t.icon_green))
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
            .child(section_label(t, "Speech models"))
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
            .child(section_label(t, "Runtime status"))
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
                "set-speech-backend",
                "Speech backend",
                "Run NeMo Parakeet locally, Whisper locally, or stream to a paired Remote Host.",
                &[
                    ("parakeet", "Parakeet"),
                    ("whisper", "Whisper"),
                    ("remote", "Remote Host"),
                ],
                &st.selected_backend,
                |s, v| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        selected_backend: Some(v.to_string()),
                        ..Default::default()
                    });
                },
            ))
            .child(divider(t))
            .child(segmented_row(
                t,
                "set-hf-policy",
                "Model download access",
                "Control whether RustyWhisper prompts before downloading models from Hugging Face.",
                &[
                    ("ask", "Ask first"),
                    ("always", "Allow"),
                    ("offline", "Offline"),
                ],
                &st.hf_access_policy,
                |s, v| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        hf_access_policy: Some(v.to_string()),
                        ..Default::default()
                    });
                },
            ))
            .child(divider(t))
            .child(segmented_row(
                t,
                "set-compute",
                "Compute device",
                "Use GPU (CUDA / Metal / Vulkan) when available or force CPU.",
                &[
                    ("auto", "Auto"),
                    ("cuda", "CUDA"),
                    ("vulkan", "Vulkan"),
                    ("cpu", "CPU"),
                ],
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
    .child(custom_speech_models_card(s, t))
    .child(
        card(t)
            .gap(4.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(section_label(t, "Microphone & capture"))
                    .child(
                        pill_button(t, "set-pick-mic", "Choose Mic", Some(&icons::MIC), false)
                            .on_press(|s: &mut AppState| {
                                s.open_menu(DropdownMenu::Mic, "set-pick-mic")
                            }),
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

fn custom_speech_models_card(s: &AppState, t: &Theme) -> El {
    if s.client_only {
        return card(t)
            .gap(8.0)
            .child(section_label(t, "Client edition"))
            .child(
                text("You are running RustyWhisper Client Edition. Local model downloads are disabled — install Full Edition to run speech models directly on this computer.")
                    .font(font(12.2, 430.0).lh(17.5))
                    .color(t.muted)
                    .wrap()
                    .w_full(),
            )
            .child(
                pill_button(
                    t,
                    "set-full-ed-dl",
                    "Download Full Edition",
                    Some(&icons::DOWNLOAD),
                    true,
                )
                .on_press(|s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.open_full_edition_download();
                    }
                }),
            );
    }

    let mut c = card(t).gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .flex_wrap()
            .gap(6.0)
            .child(section_label(t, "Custom local speech models & folders"))
            .child(
                row()
                    .gap(6.0)
                    .child(
                        pill_button(
                            t,
                            "set-pick-custom-speech",
                            "Add Local Model…",
                            Some(&icons::PLUS),
                            false,
                        )
                        .h(26.0)
                        .px(8.0)
                        .on_press(|s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.pick_and_inspect_custom_speech_model();
                            }
                        }),
                    )
                    .child(
                        pill_button(
                            t,
                            "set-open-models-dir",
                            "Models Folder",
                            Some(&icons::FOLDER),
                            false,
                        )
                        .h(26.0)
                        .px(8.0)
                        .on_press(|s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.open_models_folder();
                            }
                        }),
                    )
                    .child(
                        pill_button(
                            t,
                            "set-open-recs-dir",
                            "Recordings",
                            Some(&icons::FOLDER),
                            false,
                        )
                        .h(26.0)
                        .px(8.0)
                        .on_press(|s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.open_recordings_folder();
                            }
                        }),
                    ),
            ),
    );

    if let Some(insp) = &s.set_deep.custom_speech_inspect {
        let model_to_reg = ow_core::custom_speech::CustomSpeechModel {
            key: format!(
                "custom:{}",
                insp.label.to_ascii_lowercase().replace(' ', "-")
            ),
            label: insp.label.clone(),
            path: insp.path.clone(),
            backend: insp
                .backend
                .clone()
                .unwrap_or_else(|| "whisper".to_string()),
            arch: insp.architecture.clone(),
            streaming: None,
            meeting: None,
            multilingual: None,
            vad_gate: None,
        };
        c = c.child(
            row()
                .key("set-custom-speech-insp")
                .w_full()
                .padding(10.0)
                .gap(8.0)
                .center_y()
                .justify_between()
                .radius(9.0)
                .fill(t.tint)
                .border(1.0, t.accent.alpha(0.5))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(format!("{} ({})", insp.label, insp.architecture))
                                .font(font(12.5, 620.0))
                                .color(t.text),
                        )
                        .child(
                            text(insp.path.clone())
                                .font(font(11.0, 420.0))
                                .color(t.muted)
                                .truncate(),
                        ),
                )
                .child(
                    pill_button(
                        t,
                        "set-reg-custom-speech",
                        "Register",
                        Some(&icons::CHECK),
                        true,
                    )
                    .h(26.0)
                    .px(9.0)
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.register_custom_speech_model(model_to_reg.clone());
                        }
                    }),
                ),
        );
    }

    if s.set_deep.custom_speech_models.is_empty() {
        c = c.child(
            text("Register custom GGUF / ONNX / NeMo speech models from disk alongside built-in catalog models.")
                .font(font(11.8, 420.0))
                .color(t.muted),
        );
    } else {
        for m in &s.set_deep.custom_speech_models {
            let key_del = m.key.clone();
            c = c.child(
                row()
                    .key(format!("set-csm-{}", m.key))
                    .w_full()
                    .padding(9.0)
                    .center_y()
                    .justify_between()
                    .radius(8.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                text(format!("{} · {}", m.label, m.backend))
                                    .font(font(12.5, 600.0))
                                    .color(t.text),
                            )
                            .child(
                                text(m.path.clone())
                                    .font(font(11.0, 420.0))
                                    .color(t.muted)
                                    .truncate(),
                            ),
                    )
                    .child(
                        icon_button(
                            t,
                            format!("set-csm-rm-{}", m.key),
                            "Forget custom model",
                            &icons::TRASH,
                            t.red_text,
                            24.0,
                        )
                        .on_press(move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.forget_custom_speech_model(key_del.clone());
                            }
                        }),
                    ),
            );
        }
    }
    c
}

fn ai_cleanup_page(s: &AppState, t: &Theme) -> El {
    let st = &s.settings;
    let cleanup_on = st.cleanup_enabled;

    let mut keys_list = col().w_full().gap(6.0);
    for status in &s.api_keys {
        let prov = status.provider.clone();
        let prov_verify = status.provider.clone();
        let prov_select = status.provider.clone();
        let verifying = s.set_deep.api_key_verifying.as_deref() == Some(status.provider.as_str());
        let verify_res = s.set_deep.api_key_verify_results.get(&status.provider);

        keys_list = keys_list.child(
            col()
                .key(format!("apikey-{}", status.provider))
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(5.0)
                .radius(9.0)
                .fill(t.field)
                .border(
                    1.0,
                    if s.api_key_provider.eq_ignore_ascii_case(&status.provider) {
                        t.accent.alpha(0.5)
                    } else {
                        t.border
                    },
                )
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
                                .on_press(move |s: &mut AppState| {
                                    s.api_key_provider = prov_select.clone();
                                })
                                .child(icon(&icons::KEY, 14.0).color(t.icon_blue))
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
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(
                                    pill_button(
                                        t,
                                        format!("ver-key-{prov}"),
                                        if verifying {
                                            "Verifying…"
                                        } else {
                                            "Verify Key"
                                        },
                                        Some(&icons::CHECK),
                                        false,
                                    )
                                    .on_press(
                                        move |s: &mut AppState| {
                                            let base =
                                                s.set_deep.api_key_base_url.text.trim().to_string();
                                            s.set_deep.api_key_verifying =
                                                Some(prov_verify.clone());
                                            if let Some(b) = s.backend.clone() {
                                                b.verify_api_key(
                                                    prov_verify.clone(),
                                                    (!base.is_empty()).then_some(base),
                                                );
                                            } else {
                                                s.set_deep.api_key_verifying = None;
                                            }
                                        },
                                    ),
                                )
                                .child(if status.configured {
                                    danger_button(t, format!("del-key-{prov}"), "Remove", None)
                                        .on_press(move |s: &mut AppState| {
                                            if let Some(b) = s.backend.clone() {
                                                b.delete_api_key(prov.clone());
                                            }
                                        })
                                } else {
                                    el()
                                }),
                        ),
                )
                .child(if let Some(res) = verify_res {
                    let count_str = res
                        .models_count
                        .map(|n| format!(" · {n} models"))
                        .unwrap_or_default();
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(badge(
                            if res.valid { "Verified" } else { "Failed" },
                            if res.valid { t.green_text } else { t.red_text },
                            if res.valid { t.green_wash } else { t.red_wash },
                        ))
                        .child(
                            text(format!("{}{count_str}", res.message))
                                .font(font(11.5, 450.0))
                                .color(if res.valid { t.green_text } else { t.red_text })
                                .truncate()
                                .grow(1.0),
                        )
                } else {
                    el()
                }),
        );
    }

    page_wrap(
        "AI & Text Cleanup",
        "Cleanup runners, installed CLI agents, keyring API credentials with verification, prompts, and live profile testing.",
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
                &[("light", "Light"), ("medium", "Medium"), ("high", "High")],
                &st.cleanup_level,
                |s, v| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        cleanup_level: Some(v.to_string()),
                        ..Default::default()
                    });
                },
            )),
    )
    .child(cleanup_runner_card(s, t))
    .child(
        card(t)
            .gap(10.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(section_label(t, "API credentials (OS keyring)"))
                    .child(badge(
                        format!("Selected: {}", s.api_key_provider),
                        t.accent_soft,
                        t.tint,
                    )),
            )
            .child(keys_list)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        single_line_input(
                            t,
                            "set-apikey-input",
                            if s.set_deep.api_key_masked {
                                "Paste API key (hidden when masked)…"
                            } else {
                                "Paste API key for selected provider…"
                            },
                            &s.api_key_input,
                            |s| &mut s.api_key_input,
                        )
                        .grow(1.0),
                    )
                    .child(
                        pill_button(
                            t,
                            "set-apikey-mask",
                            if s.set_deep.api_key_masked {
                                "Show"
                            } else {
                                "Hide"
                            },
                            Some(if s.set_deep.api_key_masked {
                                &icons::EYE_OFF
                            } else {
                                &icons::CHECK
                            }),
                            false,
                        )
                        .on_press(|s: &mut AppState| {
                            s.set_deep.api_key_masked = !s.set_deep.api_key_masked;
                        }),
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
            )
            .child(
                single_line_input(
                    t,
                    "set-apikey-base",
                    "Optional custom base URL for Verify Key (e.g. http://127.0.0.1:11434/v1)…",
                    &s.set_deep.api_key_base_url,
                    |s| &mut s.set_deep.api_key_base_url,
                ),
            ),
    )
    .child(
        card(t)
            .gap(10.0)
            .child(section_label(t, "Custom cleanup prompt"))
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
                            s.toast("Saved cleanup prompt", ToastTone::Success, tx);
                        }),
                ),
            ),
    )
    .child(text_endpoints_and_judge_card(s, t))
    .child(profiles_manager_card(s, t))
}

fn text_endpoints_and_judge_card(s: &AppState, t: &Theme) -> El {
    let mut ep_card = card(t).gap(9.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "Custom LLM endpoints & local servers"))
            .child(
                pill_button(
                    t,
                    "set-detect-llm",
                    if s.set_deep.detecting_text_servers {
                        "Scanning…"
                    } else {
                        "Detect Local Servers"
                    },
                    Some(&icons::SCAN),
                    false,
                )
                .h(26.0)
                .px(8.0)
                .on_press(|s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        s.set_deep.detecting_text_servers = true;
                        b.detect_local_text_servers();
                    }
                }),
            ),
    );

    if !s.set_deep.detected_text_servers.is_empty() {
        let mut srv_row = row().w_full().gap(6.0).flex_wrap();
        for (name, url) in &s.set_deep.detected_text_servers {
            let n = name.clone();
            let u = url.clone();
            srv_row = srv_row.child(
                pill_button(
                    t,
                    format!("det-srv-{name}"),
                    format!("Use {name}"),
                    Some(&icons::ZAP),
                    false,
                )
                .h(26.0)
                .px(8.0)
                .on_press(move |s: &mut AppState| {
                    s.set_deep.text_ep_name = TextEdit::new(&n);
                    s.set_deep.text_ep_url = TextEdit::new(&u);
                }),
            );
        }
        ep_card = ep_card.child(srv_row);
    }

    ep_card = ep_card.child(
        row()
            .w_full()
            .gap(6.0)
            .child(
                single_line_input(
                    t,
                    "set-tep-name",
                    "Name (e.g. LM Studio)",
                    &s.set_deep.text_ep_name,
                    |s| &mut s.set_deep.text_ep_name,
                )
                .grow(0.9),
            )
            .child(
                single_line_input(
                    t,
                    "set-tep-url",
                    "Base URL (http://127.0.0.1:1234/v1)",
                    &s.set_deep.text_ep_url,
                    |s| &mut s.set_deep.text_ep_url,
                )
                .grow(1.5),
            )
            .child(
                pill_button(t, "set-tep-add", "Save Endpoint", Some(&icons::PLUS), true).on_press(
                    |s: &mut AppState| {
                        let name = s.set_deep.text_ep_name.text.trim().to_string();
                        let base_url = s.set_deep.text_ep_url.text.trim().to_string();
                        let api_key_env = s.set_deep.text_ep_key_env.text.trim().to_string();
                        if !name.is_empty()
                            && !base_url.is_empty()
                            && let Some(b) = s.backend.clone()
                        {
                            b.save_text_endpoint(ow_ai::llm::endpoints::TextEndpointEdit {
                                id: None,
                                name,
                                base_url,
                                api_key_env,
                                protocol: ow_ai::llm::profiles::LlmProtocol::Chat,
                            });
                        }
                    },
                ),
            ),
    );

    for ep in &s.set_deep.text_endpoints {
        let ep_id = ep.id.clone();
        ep_card = ep_card.child(
            row()
                .key(format!("set-tep-{}", ep.id))
                .w_full()
                .px(10.0)
                .py(7.0)
                .center_y()
                .justify_between()
                .radius(8.0)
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
                                .child(text(ep.name.clone()).font(font(12.5, 600.0)).color(t.text))
                                .child(if ep.in_use {
                                    badge("Active", t.green_text, t.green_wash)
                                } else {
                                    el()
                                }),
                        )
                        .child(
                            text(ep.base_url.clone())
                                .font(font(11.0, 420.0))
                                .color(t.muted)
                                .truncate(),
                        ),
                )
                .child(if !ep.builtin {
                    icon_button(
                        t,
                        format!("set-tep-del-{}", ep.id),
                        "Delete endpoint",
                        &icons::TRASH,
                        t.red_text,
                        24.0,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.delete_text_endpoint(ep_id.clone());
                        }
                    })
                } else {
                    badge("Built-in", t.muted, t.surface)
                }),
        );
    }

    // Fast Judge status & Verify
    let mut judge_card = card(t).gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(
                t,
                "Fast judgments (routing & meeting triggers)",
            ))
            .child(if let Some(opts) = &s.set_deep.fast_judge_opts {
                let dest = opts.selected.clone();
                pill_button(
                    t,
                    "set-verify-judge",
                    if s.set_deep.fast_judge_verifying {
                        "Verifying…"
                    } else {
                        "Verify Fast Judge"
                    },
                    Some(&icons::CHECK),
                    false,
                )
                .h(26.0)
                .px(8.0)
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        s.set_deep.fast_judge_verifying = true;
                        b.verify_fast_judge(dest.clone());
                    }
                })
            } else {
                el()
            }),
    );
    if let Some(opts) = &s.set_deep.fast_judge_opts {
        judge_card = judge_card.child(
            text(format!(
                "Active route: {} ({}) · {}",
                opts.selected.name,
                opts.selected.model,
                if opts.selected.local {
                    "Local"
                } else {
                    opts.selected.host.as_str()
                }
            ))
            .font(font(12.2, 500.0))
            .color(t.body),
        );
    }
    if let Some(vr) = &s.set_deep.fast_judge_verify {
        judge_card = judge_card.child(badge(
            vr.message.clone(),
            if vr.ok { t.green_text } else { t.red_text },
            if vr.ok { t.green_wash } else { t.red_wash },
        ));
    }

    col().w_full().gap(12.0).child(ep_card).child(judge_card)
}

fn cleanup_runner_card(s: &AppState, t: &Theme) -> El {
    let staged_prov = &s.set_deep.staged_cleanup_provider;
    let is_agent = staged_prov == "installed-agent";

    let mut provider_row = row().w_full().gap(5.0).flex_wrap();
    for (val, lbl) in [
        ("openai", "OpenAI"),
        ("anthropic", "Anthropic"),
        ("gemini", "Gemini"),
        ("openrouter", "OpenRouter"),
        ("google", "Google"),
        ("groq", "Groq"),
        ("typesafe", "TypeSafe"),
        ("ollama", "Ollama"),
        ("local-llm", "Local LLM"),
        ("installed-agent", "CLI Agent"),
    ] {
        let on = staged_prov.eq_ignore_ascii_case(val);
        provider_row = provider_row.child(
            pill_button(t, format!("cr-prov-{val}"), lbl, None, on)
                .grow(1.0)
                .on_press(move |s: &mut AppState| {
                    s.set_deep.staged_cleanup_provider = val.to_string();
                    if val != "installed-agent" {
                        s.api_key_provider = val.to_string();
                        s.set_deep.staged_cleanup_agent_id = None;
                    } else if s.set_deep.staged_cleanup_agent_id.is_none() {
                        s.set_deep.staged_cleanup_agent_id = s
                            .installed_agents
                            .iter()
                            .find(|a| a.available)
                            .map(|a| a.id.clone())
                            .or_else(|| Some("claude_code".to_string()));
                    }
                }),
        );
    }

    let mut c = card(t)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(section_label(t, "Cleanup runner & installed CLI agents"))
                .child(badge(
                    format!(
                        "Active: {}{}",
                        s.settings.cleanup_provider,
                        if s.settings.cleanup_model.is_empty() {
                            String::new()
                        } else {
                            format!(" · {}", s.settings.cleanup_model)
                        }
                    ),
                    t.green_text,
                    t.green_wash,
                )),
        )
        .child(provider_row);

    if is_agent {
        let mut ag_row = row().w_full().gap(6.0);
        for (aid, lbl) in [
            ("claude_code", "Claude Code"),
            ("codex", "Codex"),
            ("opencode_cli", "OpenCode"),
        ] {
            let on = s.set_deep.staged_cleanup_agent_id.as_deref() == Some(aid);
            let avail = s
                .installed_agents
                .iter()
                .any(|a| (a.id == aid || a.id == format!("{aid}-cli")) && a.available);
            ag_row = ag_row.child(
                pill_button(
                    t,
                    format!("cr-ag-{aid}"),
                    if avail {
                        format!("{lbl} ✓")
                    } else {
                        lbl.to_string()
                    },
                    None,
                    on,
                )
                .grow(1.0)
                .on_press(move |s: &mut AppState| {
                    s.set_deep.staged_cleanup_agent_id = Some(aid.to_string());
                }),
            );
        }
        c = c.child(ag_row);
    }

    c.child(
        row()
            .w_full()
            .gap(8.0)
            .child(
                single_line_input(
                    t,
                    "cr-model-in",
                    "Model ID (optional, e.g. gpt-4o-mini, claude-3-5-haiku)…",
                    &s.set_deep.staged_cleanup_model,
                    |s| &mut s.set_deep.staged_cleanup_model,
                )
                .grow(1.0),
            )
            .child(
                pill_button(
                    t,
                    "cr-apply-btn",
                    if s.set_deep.cleanup_runner_busy {
                        "Applying…"
                    } else {
                        "Apply Runner"
                    },
                    Some(&icons::CHECK),
                    true,
                )
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    let prov = s.set_deep.staged_cleanup_provider.clone();
                    let model = s.set_deep.staged_cleanup_model.text.trim().to_string();
                    let agent_id = if prov == "installed-agent" {
                        s.set_deep.staged_cleanup_agent_id.clone()
                    } else {
                        None
                    };
                    if let Some(b) = s.backend.clone() {
                        s.set_deep.cleanup_runner_busy = true;
                        b.apply_cleanup_runner(prov, model, agent_id, false);
                    } else {
                        s.settings.cleanup_provider = prov;
                        s.settings.cleanup_model = model;
                        s.toast("Cleanup runner applied", ToastTone::Success, tx);
                    }
                }),
            ),
    )
}

fn profiles_manager_card(s: &AppState, t: &Theme) -> El {
    let mut c = card(t).gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "AI cleanup profiles"))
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
        let try_p = p.clone();
        c = c.child(
            row()
                .key(format!("set-prof-{}", p.id))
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
                    row()
                        .gap(6.0)
                        .child(
                            pill_button(
                                t,
                                format!("set-prof-try-{}", p.id),
                                "Try",
                                Some(&icons::PLAY),
                                false,
                            )
                            .on_press(move |s: &mut AppState| {
                                s.set_deep.profile_trial =
                                    Some(ProfileTrialState::new(try_p.clone()));
                            }),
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

    let label_parts =
        s.settings
            .overlay_label_parts
            .unwrap_or(ow_app::controller::UiOverlayLabelParts {
                dot: true,
                status: true,
                timer: true,
            });
    let accent_now = s.settings.accent_color.trim().to_ascii_lowercase();
    let mut accent_row = row().w_full().gap(8.0).center_y().flex_wrap();
    for &(key, label, hex) in crate::theme::ACCENT_PRESETS {
        let on = accent_now == key || (accent_now.is_empty() && key == "blue");
        accent_row = accent_row.child(
            row()
                .key(format!("set-accent-{key}"))
                .role("radio")
                .label(format!("Accent {label}"))
                .checked(on)
                .focusable(true)
                .px(10.0)
                .h(32.0)
                .gap(7.0)
                .center_y()
                .radius(9.0)
                .fill(if on { t.tint } else { t.field })
                .border(
                    if on { 2.0 } else { 1.0 },
                    if on { t.accent } else { t.border },
                )
                .hover_fill(t.hover)
                .on_press(move |s: &mut AppState| {
                    s.settings.accent_color = key.to_string();
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        accent_color: Some(key.to_string()),
                        ..Default::default()
                    });
                })
                .child(el().size(14.0, 14.0).radius(7.0).fill(Color::srgb(hex)))
                .child(
                    text(label)
                        .font(font(12.0, if on { 620.0 } else { 480.0 }))
                        .color(if on { t.text } else { t.muted }),
                ),
        );
    }

    let font_scale_str = s.settings.font_scale.to_string();
    let hidden_look = s.settings.overlay_look == "hidden";

    page_wrap(
        "Recording Overlay & Appearance",
        "Customize theme accent color, interface text zoom, live preview layout, and all 11 GPU voice visualizations.",
        t,
    )
    .child(
        card(t)
            .gap(12.0)
            .child(section_label(t, "Accent color & interface scale"))
            .child(accent_row)
            .child(divider(t))
            .child(segmented_row(
                t,
                "set-font-scale",
                "Interface text size",
                "Scales typography, controls, and dialogs cleanly across the desktop app.",
                &[
                    ("90", "90%"),
                    ("100", "100%"),
                    ("115", "115%"),
                    ("130", "130%"),
                ],
                &font_scale_str,
                |s, v| {
                    if let Ok(scale) = v.parse::<u16>() {
                        s.settings.font_scale = scale;
                        s.dispatch_patch_settings(UiAppSettingsPatch {
                            font_scale: Some(scale),
                            ..Default::default()
                        });
                    }
                },
            )),
    )
    .child(
        card(t)
            .gap(14.0)
            .child(section_label(t, "Live preview"))
            .child(preview_pill)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(section_label(t, "All 11 overlay looks"))
                    .child(
                        pill_button(
                            t,
                            "set-ov-hidden",
                            if hidden_look {
                                "Overlay Hidden"
                            } else {
                                "Hide Overlay"
                            },
                            Some(&icons::EYE_OFF),
                            hidden_look,
                        )
                        .on_press(move |s: &mut AppState| {
                            let next = if hidden_look {
                                if s.settings.overlay_visible_look.is_empty() {
                                    "bars".to_string()
                                } else {
                                    s.settings.overlay_visible_look.clone()
                                }
                            } else {
                                "hidden".to_string()
                            };
                            s.dispatch_patch_settings(UiAppSettingsPatch {
                                overlay_look: Some(next),
                                ..Default::default()
                            });
                        }),
                    ),
            )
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
            ))
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .opacity(if show_labels { 1.0 } else { 0.45 })
                    .child(
                        pill_button(t, "set-ov-dot", "Status dot", None, label_parts.dot)
                            .on_press(move |s: &mut AppState| {
                                let mut parts = label_parts;
                                parts.dot = !parts.dot;
                                s.settings.overlay_label_parts = Some(parts);
                                s.dispatch_patch_settings(UiAppSettingsPatch {
                                    overlay_label_parts: Some(parts),
                                    ..Default::default()
                                });
                            }),
                    )
                    .child(
                        pill_button(t, "set-ov-status", "Phase text", None, label_parts.status)
                            .on_press(move |s: &mut AppState| {
                                let mut parts = label_parts;
                                parts.status = !parts.status;
                                s.settings.overlay_label_parts = Some(parts);
                                s.dispatch_patch_settings(UiAppSettingsPatch {
                                    overlay_label_parts: Some(parts),
                                    ..Default::default()
                                });
                            }),
                    )
                    .child(
                        pill_button(t, "set-ov-timer", "Elapsed clock", None, label_parts.timer)
                            .on_press(move |s: &mut AppState| {
                                let mut parts = label_parts;
                                parts.timer = !parts.timer;
                                s.settings.overlay_label_parts = Some(parts);
                                s.dispatch_patch_settings(UiAppSettingsPatch {
                                    overlay_label_parts: Some(parts),
                                    ..Default::default()
                                });
                            }),
                    ),
            )
            .child(divider(t))
            .child(segmented_row(
                t,
                "set-prev-layout",
                "Live preview bubble position",
                "Where live streaming words appear relative to the overlay pill.",
                &[
                    ("bottom_bar", "Above pill"),
                    ("floating_card", "Below pill"),
                    ("hidden", "Hidden"),
                ],
                &s.settings.preview_layout,
                |s, v| {
                    s.settings.preview_layout = v.to_string();
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        preview_layout: Some(v.to_string()),
                        ..Default::default()
                    });
                },
            ))
            .child(segmented_row(
                t,
                "set-prev-font",
                "Live preview text size",
                "Font size of streaming captions above or below the overlay pill.",
                &[("11", "11 pt"), ("13", "13 pt"), ("15", "15 pt"), ("18", "18 pt")],
                &s.settings.preview_font_size_pt.to_string(),
                |s, v| {
                    if let Ok(pt) = v.parse::<u16>() {
                        s.settings.preview_font_size_pt = pt;
                        s.dispatch_patch_settings(UiAppSettingsPatch {
                            preview_font_size_pt: Some(pt),
                            ..Default::default()
                        });
                    }
                },
            )),
    )
}

fn personalize_page(s: &AppState, t: &Theme) -> El {
    let in_transforms = s.set_deep.personalize_transforms_tab;
    let tab_btn = |tab: PersonalizeTab, label: &'static str| {
        pill_button(
            t,
            format!("pers-tab-{label}"),
            label,
            None,
            !in_transforms && s.personalize_tab == tab,
        )
        .on_press(move |s: &mut AppState| {
            s.set_deep.personalize_transforms_tab = false;
            s.personalize_tab = tab;
        })
    };

    let tabs = row()
        .gap(8.0)
        .child(tab_btn(PersonalizeTab::Dictionary, "Dictionary"))
        .child(tab_btn(PersonalizeTab::Snippets, "Snippets"))
        .child(tab_btn(PersonalizeTab::AppStyles, "App Styles"))
        .child(tab_btn(PersonalizeTab::CleanupRules, "Cleanup Rules"))
        .child(
            pill_button(
                t,
                "pers-tab-transforms",
                format!("Transforms ({})", s.set_deep.transforms.len()),
                Some(&icons::WAND_SPARKLES),
                in_transforms,
            )
            .on_press(|s: &mut AppState| {
                s.set_deep.personalize_transforms_tab = true;
                if let Some(b) = s.backend.clone() {
                    b.list_transforms();
                }
            }),
        );

    let body = if in_transforms {
        settings_automate::transforms_panel(s, t)
    } else {
        match s.personalize_tab {
            PersonalizeTab::Dictionary => dictionary_tab_view(s, t),
            PersonalizeTab::Snippets => snippets_tab_view(s, t),
            PersonalizeTab::AppStyles => app_styles_tab_view(s, t),
            PersonalizeTab::CleanupRules => cleanup_rules_tab_view(s, t),
        }
    };

    page_wrap(
        "Personalization",
        "Teach RustyWhisper your vocabulary, voice snippets, per-app tones, learned cleanup rules, and text transforms.",
        t,
    )
    .child(tabs)
    .child(body)
}

fn dictionary_tab_view(s: &AppState, t: &Theme) -> El {
    let steer = s.set_deep.core_bool("dictionary_steer_recognition", true);
    let learn = s.set_deep.core_bool("dictionary_learn_enabled", false);
    let q = s.set_deep.dict_search.text.trim().to_ascii_lowercase();

    let mut c = card(t)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "dict-replace",
                        "Word or name (e.g. NeMo-Speech.cpp)…",
                        &s.dict_replace_input,
                        |s| &mut s.dict_replace_input,
                    )
                    .grow(1.0),
                )
                .child(
                    single_line_input(
                        t,
                        "dict-phrase",
                        "Sounds like (optional)…",
                        &s.dict_phrase_input,
                        |s| &mut s.dict_phrase_input,
                    )
                    .grow(1.0),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "dict-notes",
                        "Optional note (e.g. Product name)…",
                        &s.set_deep.dict_notes_input,
                        |s| &mut s.set_deep.dict_notes_input,
                    )
                    .grow(1.0),
                )
                .child(
                    pill_button(t, "dict-add", "Add Word", Some(&icons::PLUS), true).on_press(
                        |s: &mut AppState| {
                            let repl = s.dict_replace_input.text.trim().to_string();
                            let spoken = s.dict_phrase_input.text.trim().to_string();
                            let notes = s.set_deep.dict_notes_input.text.trim().to_string();
                            let (phrase, replacement) = if !repl.is_empty() {
                                (
                                    if spoken.is_empty() {
                                        repl.to_lowercase()
                                    } else {
                                        spoken
                                    },
                                    repl,
                                )
                            } else if !spoken.is_empty() {
                                (spoken.to_lowercase(), spoken)
                            } else {
                                return;
                            };
                            if let Some(b) = s.backend.clone() {
                                b.upsert_dictionary(UiDictionaryEntryInput {
                                    id: None,
                                    phrase,
                                    replacement,
                                    case_sensitive: false,
                                    notes: (!notes.is_empty()).then_some(notes),
                                });
                                s.set_deep.dict_notes_input = TextEdit::new("");
                            }
                        },
                    ),
                ),
        )
        .child(divider(t))
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(
                    search_field(
                        t,
                        "dict-search",
                        "Filter dictionary words…",
                        &s.set_deep.dict_search,
                        |s| &mut s.set_deep.dict_search,
                        Some(|s, _| s.set_deep.dict_search = TextEdit::new("")),
                    )
                    .grow(1.0),
                )
                .child(badge(
                    format!("{} / 500", s.dictionary.len()),
                    t.muted,
                    t.field,
                )),
        );

    for d in s.dictionary.iter().filter(|d| {
        q.is_empty()
            || d.phrase.to_ascii_lowercase().contains(&q)
            || d.replacement.to_ascii_lowercase().contains(&q)
            || d.notes
                .as_deref()
                .is_some_and(|n| n.to_ascii_lowercase().contains(&q))
    }) {
        let id = d.id.clone();
        let star_id = d.id.clone();
        let next_star = !d.starred;
        c = c.child(
            row()
                .key(format!("dict-{}", d.id))
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(8.0)
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .center_y()
                .justify_between()
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(7.0)
                        .center_y()
                        .child(
                            text(format!("{}  →  {}", d.phrase, d.replacement))
                                .font(font(13.0, 520.0))
                                .color(t.text)
                                .truncate(),
                        )
                        .child(if d.starred {
                            badge("Priority", t.amber_text, t.amber_wash)
                        } else {
                            el()
                        })
                        .child(if d.learned {
                            badge("Learned", t.purple_text, t.purple_wash)
                        } else {
                            el()
                        }),
                )
                .child(
                    row()
                        .gap(4.0)
                        .center_y()
                        .child(if d.learned {
                            let undo_id = d.id.clone();
                            pill_button(t, format!("dict-undo-{}", d.id), "Undo", None, false)
                                .h(24.0)
                                .px(7.0)
                                .on_press(move |s: &mut AppState| {
                                    if let Some(b) = s.backend.clone() {
                                        b.undo_dictionary_correction(undo_id.clone());
                                    }
                                })
                        } else {
                            el()
                        })
                        .child(
                            icon_button(
                                t,
                                format!("dict-star-{}", d.id),
                                if d.starred {
                                    "Unstar dictionary word"
                                } else {
                                    "Star dictionary word for speech priority"
                                },
                                &icons::STAR,
                                if d.starred { t.amber } else { t.muted },
                                26.0,
                            )
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.set_dictionary_starred(star_id.clone(), next_star);
                                } else if let Some(item) =
                                    s.dictionary.iter_mut().find(|x| x.id == star_id)
                                {
                                    item.starred = next_star;
                                }
                            }),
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
                ),
        );
    }

    col()
        .w_full()
        .gap(12.0)
        .child(c)
        .child(
            card(t)
                .gap(4.0)
                .child(section_label(t, "How your dictionary is used"))
                .child(setting_switch(
                    t,
                    "dict-steer-sw",
                    "Steer the speech model",
                    "Send up to 50 words (starred words first) as recognition hints to supported speech engines.",
                    steer,
                    move |s, _| {
                        if let Some(b) = s.backend.clone() {
                            b.patch_core_bool("dictionary_steer_recognition", !steer);
                        }
                    },
                ))
                .child(divider(t))
                .child(setting_switch(
                    t,
                    "dict-learn-sw",
                    "Learn from my corrections",
                    "Automatically learn names and spellings you correct after pasting.",
                    learn,
                    move |s, _| {
                        if let Some(b) = s.backend.clone() {
                            b.patch_core_bool("dictionary_learn_enabled", !learn);
                        }
                    },
                ))
                .child(divider(t))
                .child(
                    row()
                        .w_full()
                        .pt(6.0)
                        .gap(8.0)
                        .flex_wrap()
                        .child(
                            pill_button(
                                t,
                                "dict-keep-learned",
                                "Keep Learned Corrections",
                                Some(&icons::CHECK),
                                false,
                            )
                            .h(28.0)
                            .on_press(|s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.keep_dictionary_corrections();
                                }
                            }),
                        )
                        .child(
                            pill_button(
                                t,
                                "dict-apply-spelling",
                                "Apply Spelling Rules",
                                Some(&icons::WAND_SPARKLES),
                                false,
                            )
                            .h(28.0)
                            .on_press(|s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.apply_dictionary_spelling_rules(true);
                                }
                            }),
                        ),
                ),
        )
}

fn snippets_tab_view(s: &AppState, t: &Theme) -> El {
    let snippets_on = s.set_deep.core_bool("snippets_enabled", true);
    let mut c = card(t)
        .gap(10.0)
        .child(setting_switch(
            t,
            "snip-en-sw",
            "Expand snippets while dictating",
            "Replace spoken voice triggers with saved templates during live dictation.",
            snippets_on,
            move |s, _| {
                if let Some(b) = s.backend.clone() {
                    b.patch_core_bool("snippets_enabled", !snippets_on);
                }
            },
        ))
        .child(divider(t))
        .child(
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
    if !s.set_deep.snippet_hints.is_empty() {
        let mut hints = row()
            .w_full()
            .gap(5.0)
            .flex_wrap()
            .center_y()
            .child(text("Hints:").font(font(11.0, 600.0)).color(t.muted));
        for (idx, h) in s.set_deep.snippet_hints.iter().take(6).enumerate() {
            hints = hints
                .child(badge(h.clone(), t.accent_soft, t.tint).key(format!("snip-hint-{idx}")));
        }
        c = c.child(hints);
    }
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

fn app_styles_tab_view(s: &AppState, t: &Theme) -> El {
    let app_aware = s.set_deep.core_bool("app_context_enabled", true);
    let styles_on = s.set_deep.core_bool("app_styles_enabled", true);

    let mut c = card(t)
        .gap(10.0)
        .child(setting_switch(
            t,
            "st-app-aware",
            "Know which app I'm dictating into",
            "Detect the active application window so RustyWhisper can match tone automatically.",
            app_aware,
            move |s, _| {
                if let Some(b) = s.backend.clone() {
                    b.patch_core_bool("app_context_enabled", !app_aware);
                }
            },
        ))
        .child(divider(t))
        .child(setting_switch(
            t,
            "st-match-tone",
            "Match tone to each app",
            "Shift automatically between formal email prose and casual chat replies.",
            styles_on,
            move |s, _| {
                if let Some(b) = s.backend.clone() {
                    b.patch_core_bool("app_styles_enabled", !styles_on);
                }
            },
        ))
        .child(divider(t))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .flex_wrap()
                .center_y()
                .child(
                    text("Quick category:")
                        .font(font(11.5, 540.0))
                        .color(t.muted),
                )
                .child(
                    pill_button(t, "style-cat-email", "Email · Formal", None, false)
                        .h(24.0)
                        .px(8.0)
                        .on_press(|s: &mut AppState| {
                            s.style_app_input = TextEdit::new("Outlook");
                            s.style_tone_input = TextEdit::new("professional, concise");
                        }),
                )
                .child(
                    pill_button(t, "style-cat-chat", "Chat · Casual", None, false)
                        .h(24.0)
                        .px(8.0)
                        .on_press(|s: &mut AppState| {
                            s.style_app_input = TextEdit::new("Slack");
                            s.style_tone_input = TextEdit::new("casual, friendly");
                        }),
                )
                .child(
                    pill_button(t, "style-cat-code", "IDE · Technical", None, false)
                        .h(24.0)
                        .px(8.0)
                        .on_press(|s: &mut AppState| {
                            s.style_app_input = TextEdit::new("VS Code");
                            s.style_tone_input = TextEdit::new("technical, precise");
                        }),
                ),
        )
        .child(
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
                    single_line_input(
                        t,
                        "style-custom-inst",
                        "Optional extra prompt…",
                        &s.set_deep.style_custom_inst_input,
                        |s| &mut s.set_deep.style_custom_inst_input,
                    )
                    .grow(1.2),
                )
                .child(
                    pill_button(t, "style-add", "Add", Some(&icons::PLUS), true).on_press(
                        |s: &mut AppState| {
                            let app_name = s.style_app_input.text.trim().to_string();
                            let tone = s.style_tone_input.text.trim().to_string();
                            let custom_instruction =
                                s.set_deep.style_custom_inst_input.text.trim().to_string();
                            if !app_name.is_empty()
                                && let Some(b) = s.backend.clone()
                            {
                                b.upsert_app_style(UiAppStyleRuleInput {
                                    id: None,
                                    app_name,
                                    category: "custom".into(),
                                    tone,
                                    custom_instruction,
                                    enabled: true,
                                });
                                s.set_deep.style_custom_inst_input = TextEdit::new("");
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

fn cleanup_rules_tab_view(s: &AppState, t: &Theme) -> El {
    let dictating = s.set_deep.rule_dictating;
    let polishing = s.set_deep.rule_polishing;
    let mut c = card(t)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(t, "rule-name", "Rule name…", &s.rule_name_input, |s| {
                        &mut s.rule_name_input
                    })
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
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    pill_button(
                        t,
                        "rule-dictate-btn",
                        if dictating {
                            "Stop Dictating Rule"
                        } else {
                            "Dictate Rule"
                        },
                        Some(if dictating {
                            &icons::SQUARE
                        } else {
                            &icons::MIC
                        }),
                        dictating,
                    )
                    .h(28.0)
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            if dictating {
                                if let Some(req) = s.set_deep.rule_dictate_req_id.clone() {
                                    b.stop_cleanup_rule(req, false);
                                }
                            } else {
                                let req = format!(
                                    "rule-{}",
                                    std::time::SystemTime::now()
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .map_or(0, |d| d.as_millis())
                                );
                                s.set_deep.rule_dictating = true;
                                s.set_deep.rule_dictate_req_id = Some(req.clone());
                                b.dictate_cleanup_rule(req);
                            }
                        }
                    }),
                )
                .child(
                    pill_button(
                        t,
                        "rule-polish-btn",
                        if polishing {
                            "Polishing…"
                        } else {
                            "Polish with AI"
                        },
                        Some(&icons::WAND_SPARKLES),
                        false,
                    )
                    .h(28.0)
                    .on_press(|s: &mut AppState| {
                        let inst = s.rule_inst_input.text.trim().to_string();
                        if !inst.is_empty()
                            && !s.set_deep.rule_polishing
                            && let Some(b) = s.backend.clone()
                        {
                            s.set_deep.rule_polishing = true;
                            b.polish_cleanup_rule(
                                inst,
                                s.settings.cleanup_provider.clone(),
                                s.settings.cleanup_model.clone(),
                            );
                        }
                    }),
                ),
        );
    for r in &s.cleanup_rules {
        let id = r.id.clone();
        let toggle_rule = r.clone();
        c = c.child(
            row()
                .key(format!("rule-{}", r.id))
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(8.0)
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .center_y()
                .justify_between()
                .child(
                    text(format!("{}: {}", r.name, r.instruction))
                        .font(font(13.0, 500.0))
                        .color(if r.enabled { t.text } else { t.faint })
                        .truncate()
                        .grow(1.0),
                )
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(switch(
                            t,
                            format!("rule-en-{}", r.id),
                            format!("Enable {}", r.name),
                            r.enabled,
                            move |s, _| {
                                if let Some(b) = s.backend.clone() {
                                    b.upsert_cleanup_rule(UiCleanupRuleInput {
                                        id: Some(toggle_rule.id.clone()),
                                        name: toggle_rule.name.clone(),
                                        instruction: toggle_rule.instruction.clone(),
                                        source: toggle_rule.source.clone(),
                                        enabled: !toggle_rule.enabled,
                                    });
                                }
                            },
                        ))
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
                ),
        );
    }
    c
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
            .child(section_label(t, "Meeting Mode"))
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
            ))
            .child(divider(t))
            .child(segmented_row(
                t,
                "set-mtg-dash-bind",
                "Meeting dashboard network access",
                "Keep the live web dashboard local to this machine or allow LAN viewers.",
                &[("loopback", "This computer"), ("lan", "Local network")],
                &st.meeting_dashboard_bind,
                |s, v| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        meeting_dashboard_bind: Some(v.to_string()),
                        ..Default::default()
                    });
                },
            )),
    )
    .child(
        card(t)
            .gap(4.0)
            .child(section_label(t, "Walkthrough capture"))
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
    let call_detect = s.set_deep.core_bool("call_watch_enabled", true);
    let mut c = card(t)
        .gap(8.0)
        .child(section_label(t, "Call detection & app rules"))
        .child(setting_switch(
            t,
            "set-call-watch-en",
            "Detect video & voice calls automatically",
            "Show a non-intrusive card when Teams, Zoom, Meet, Discord, or Slack calls begin.",
            call_detect,
            move |s, _| {
                if let Some(b) = s.backend.clone() {
                    b.patch_core_bool("call_watch_enabled", !call_detect);
                }
            },
        ))
        .child(divider(t));
    for rule in &s.call_app_rules {
        let mut pills = row().gap(4.0);
        for (pol, lbl) in [
            ("default", "Default"),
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

    let role_client = !host_enabled || s.settings.remote_paired_host.is_some();
    let mut page = page_wrap(
        "Remote Engine",
        "Offload heavy GPU speech & AI inference to a trusted desktop host over LAN or Tailscale.",
        t,
    )
    .child(
        row()
            .key("set-remote-role-switcher")
            .w_full()
            .gap(10.0)
            .child(
                col()
                    .key("set-role-use-host")
                    .role("radio")
                    .label("Use another computer")
                    .checked(role_client && !host_enabled)
                    .focusable(true)
                    .grow(1.0)
                    .padding(12.0)
                    .gap(4.0)
                    .radius(12.0)
                    .fill(if !host_enabled { t.tint } else { t.surface })
                    .border(
                        if !host_enabled { 2.0 } else { 1.0 },
                        if !host_enabled { t.accent } else { t.border },
                    )
                    .on_press(|s: &mut AppState| {
                        s.remote_extra.pair_modal_open = true;
                        s.rem_deep.pair_modal_tab = crate::state_remote::PairModalTab::Client;
                        if let Some(b) = s.backend.clone() {
                            b.scan_remote_hosts();
                        }
                    })
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(icon(&icons::WIFI, 15.0).color(t.accent_soft))
                            .child(
                                text("Use another computer")
                                    .font(font(13.5, 620.0))
                                    .color(t.text),
                            ),
                    )
                    .child(
                        text("Connect this device to a GPU desktop running RustyWhisper Host.")
                            .font(font(11.5, 420.0))
                            .color(t.muted)
                            .wrap(),
                    ),
            )
            .child(if s.client_only {
                el()
            } else {
                col()
                    .key("set-role-share-host")
                    .role("radio")
                    .label("Share this computer")
                    .checked(host_enabled)
                    .focusable(true)
                    .grow(1.0)
                    .padding(12.0)
                    .gap(4.0)
                    .radius(12.0)
                    .fill(if host_enabled {
                        t.purple_wash
                    } else {
                        t.surface
                    })
                    .border(
                        if host_enabled { 2.0 } else { 1.0 },
                        if host_enabled { t.purple } else { t.border },
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.set_remote_host_mode(!host_enabled);
                        }
                    })
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(icon(&icons::SERVER, 15.0).color(t.purple_text))
                            .child(
                                text("Share this computer")
                                    .font(font(13.5, 620.0))
                                    .color(t.text),
                            ),
                    )
                    .child(
                        text("Serve speech recognition & cleanup from this GPU to paired devices.")
                            .font(font(11.5, 420.0))
                            .color(t.muted)
                            .wrap(),
                    )
            }),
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
    );
    if let Some(extra) = crate::pages::remote_panels::settings_extra_cards(s, t) {
        page = page.child(extra);
    }
    page
}

fn storage_updates_page(s: &AppState, t: &Theme, wide: bool) -> El {
    let st = &s.settings;
    let check_upd = st.check_for_updates;

    let mut page = page_wrap(
        "Storage, Backups & Updates",
        "Manage save folders, scheduled backups, sanitized restore, data import, logs, and runtime updates.",
        t,
    )
    .child(settings_automate::storage_tab_strip(s, t));

    match s.set_deep.storage_tab {
        StorageTab::StorageBackups => {
            let mut ret_card = card(t).gap(6.0).child(segmented_row(
                t,
                "set-retention",
                "Audio retention policy",
                "Control how long recorded WAV files are kept alongside transcripts.",
                &[
                    ("unlimited", "Keep All"),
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
            ));
            if st.retention_mode == "count" {
                ret_card = ret_card.child(segmented_row(
                    t,
                    "set-ret-count",
                    "Maximum saved audio recordings",
                    "Oldest audio files are pruned automatically while transcripts stay.",
                    &[
                        ("50", "50"),
                        ("200", "200"),
                        ("500", "500"),
                        ("1000", "1,000"),
                    ],
                    &st.retention_max_count.to_string(),
                    |s, v| {
                        if let Ok(n) = v.parse::<u32>() {
                            s.dispatch_patch_settings(UiAppSettingsPatch {
                                retention_max_count: Some(n),
                                ..Default::default()
                            });
                        }
                    },
                ));
            } else if st.retention_mode == "size" {
                ret_card = ret_card.child(segmented_row(
                    t,
                    "set-ret-mb",
                    "Maximum audio storage cap",
                    "Oldest audio recordings are pruned once total audio exceeds this cap.",
                    &[
                        ("250", "250 MB"),
                        ("1024", "1 GB"),
                        ("5120", "5 GB"),
                        ("10240", "10 GB"),
                    ],
                    &st.retention_max_mb.to_string(),
                    |s, v| {
                        if let Ok(mb) = v.parse::<u32>() {
                            s.dispatch_patch_settings(UiAppSettingsPatch {
                                retention_max_mb: Some(mb),
                                ..Default::default()
                            });
                        }
                    },
                ));
            }
            page = page
                .child(ret_card)
                .child(settings_automate::storage_backups_deep_page(s, t, wide));
        }
        StorageTab::UpdatesRuntime => {
            page = page
                .child(
                    card(t)
                        .gap(6.0)
                        .child(
                            row()
                                .w_full()
                                .center_y()
                                .justify_between()
                                .child(section_label(t, "Updates & diagnostics"))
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
                                            .on_press(
                                                |s: &mut AppState| s.update_modal.open = true,
                                            ),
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
                                            .on_press(AppState::check_for_updates),
                                        ),
                                ),
                        )
                        .child(setting_switch(
                            t,
                            "set-upd-auto",
                            "Check for updates automatically",
                            "Notify when a new signed RustyWhisper release is published.",
                            check_upd,
                            move |s, _| {
                                s.dispatch_patch_settings(UiAppSettingsPatch {
                                    check_for_updates: Some(!check_upd),
                                    ..Default::default()
                                });
                            },
                        ))
                        .child(divider(t))
                        .child(
                            row()
                                .w_full()
                                .gap(8.0)
                                .child(
                                    pill_button(
                                        t,
                                        "upd-open-logs",
                                        "Open Logs Folder",
                                        Some(&icons::FOLDER),
                                        false,
                                    )
                                    .on_press(
                                        |s: &mut AppState| {
                                            if let Some(b) = s.backend.clone() {
                                                b.open_logs_folder();
                                            }
                                        },
                                    ),
                                )
                                .child(
                                    pill_button(
                                        t,
                                        "upd-reveal-log",
                                        "Reveal Log Export",
                                        Some(&icons::EXTERNAL_LINK),
                                        false,
                                    )
                                    .on_press(
                                        |s: &mut AppState| {
                                            let exp = s.set_deep.last_exported_log_path.clone();
                                            if let Some(b) = s.backend.clone() {
                                                b.reveal_log_export(exp);
                                            }
                                        },
                                    ),
                                ),
                        ),
                )
                .child(about_diagnostics_card(s, t))
                .child(components_manager_card(s, t));
        }
    }

    page
}

fn toggle_core_bool(s: &mut AppState, key: &'static str, value: bool) {
    if let Some(b) = s.backend.clone() {
        b.patch_core_bool(key, value);
    } else {
        s.set_deep.core.insert(key.into(), value.into());
    }
}

fn developer_page(s: &AppState, t: &Theme) -> El {
    let dev_mode = s.settings.developer_mode;
    let mut dev = card(t)
        .gap(6.0)
        .child(section_label(t, "Developer"))
        .child(setting_switch(
            t,
            "set-dev-mode",
            "Developer mode",
            "Show the options below, runtime diagnostics, and a demo meeting on the Meeting page.",
            dev_mode,
            move |s, _| {
                s.dispatch_patch_settings(UiAppSettingsPatch {
                    developer_mode: Some(!dev_mode),
                    ..Default::default()
                });
            },
        ));
    if dev_mode {
        let own = s.captures_own_windows();
        dev = dev.child(divider(t)).child(setting_switch(
            t,
            "set-dev-capture-own",
            "Capture RustyWhisper's own windows",
            "Walkthroughs and Snap treat this app like any other window. The capture controls stay out of the picture.",
            own,
            move |s, _| toggle_core_bool(s, "developer_capture_own_windows", !own),
        ));
    }

    let guard = s
        .set_deep
        .core_bool("meeting_redecode_coverage_guard", false);
    let mut page = page_wrap(
        "Developer options",
        "Tools for working on RustyWhisper itself, and meeting re-transcription safeguards.",
        t,
    )
    .child(dev)
    .child(
        card(t)
            .gap(6.0)
            .child(section_label(t, "Meeting re-transcription"))
            .child(setting_switch(
                t,
                "set-dev-redecode-guard",
                "Keep the live transcript if re-transcription is much shorter",
                "Keep the original if a final pass or retry has fewer than 80% of its words.",
                guard,
                move |s, _| toggle_core_bool(s, "meeting_redecode_coverage_guard", !guard),
            )),
    );
    if dev_mode && let Some(d) = &s.diagnostics {
        let mut lines = vec![
            format!(
                "Version: {} ({}) · Packaged: {}",
                d.version,
                d.platform,
                if d.packaged { "yes" } else { "no" }
            ),
            format!("Data root: {}", d.data_root),
            format!(
                "Database: {} MB ({}, schema v{})",
                d.db_size_mb,
                if d.database_open { "open" } else { "closed" },
                d.schema_version
            ),
            format!(
                "Keyring: {} ({}) · Staged restarts: {}",
                d.credential_backend,
                if d.credential_available {
                    "ready"
                } else {
                    "unavailable"
                },
                d.staged_restarts_pending
            ),
        ];
        if !d.installed_components.is_empty() {
            lines.push(format!("Components: {}", d.installed_components.join(", ")));
        }
        if !d.bootstrap_warnings.is_empty() {
            lines.push(format!("Warnings: {}", d.bootstrap_warnings.join(" · ")));
        }
        let mut diag = card(t)
            .gap(6.0)
            .child(section_label(t, "Runtime diagnostics"));
        for line in lines {
            diag = diag.child(
                text(line)
                    .font(font(12.0, 450.0))
                    .color(t.muted)
                    .wrap()
                    .w_full(),
            );
        }
        page = page.child(diag);
    }
    page
}

fn about_diagnostics_card(s: &AppState, t: &Theme) -> El {
    let diag = &s.set_deep.app_info;
    let report_copy = diag.report_text();
    let copied = s
        .copied_key
        .as_ref()
        .is_some_and(|(k, _)| k == "app-info-diag");

    let mut c = card(t)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(section_label(t, "About & diagnostics"))
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            pill_button(
                                t,
                                "about-refresh-info",
                                "Refresh",
                                Some(&icons::REFRESH),
                                false,
                            )
                            .on_press(|s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.get_app_info();
                                }
                            }),
                        )
                        .child(
                            pill_button(
                                t,
                                "about-copy-diag",
                                if copied { "Copied" } else { "Copy Diagnostics" },
                                Some(&icons::COPY),
                                false,
                            )
                            .on_press(
                                move |s: &mut AppState, tx: &mut Tx| {
                                    s.copy_text("app-info-diag", report_copy.clone(), tx);
                                },
                            ),
                        ),
                ),
        )
        .child(
            row()
                .w_full()
                .padding(10.0)
                .gap(10.0)
                .center_y()
                .justify_between()
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    col()
                        .gap(2.0)
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(
                                    text(diag.info.name.clone())
                                        .font(font(14.0, 650.0))
                                        .color(t.text),
                                )
                                .child(badge(
                                    format!("v{}", diag.info.version),
                                    t.accent_soft,
                                    t.tint,
                                )),
                        )
                        .child(
                            text(format!("Platform: {} ({})", diag.info.platform, diag.arch))
                                .font(font(12.0, 450.0))
                                .color(t.muted),
                        ),
                )
                .child(badge(
                    if diag.loaded {
                        "Live Paths"
                    } else {
                        "Build Metadata"
                    },
                    if diag.loaded { t.green_text } else { t.muted },
                    if diag.loaded { t.green_wash } else { t.surface },
                )),
        );

    if let Some(paths) = &diag.paths {
        let rows: [(&str, &str, String); 6] = [
            ("data", "Data folder", paths.data_dir.display().to_string()),
            (
                "config",
                "Config folder",
                paths.config_dir.display().to_string(),
            ),
            ("logs", "Logs folder", paths.log_dir.display().to_string()),
            (
                "backups",
                "Backups folder",
                paths.backups_dir.display().to_string(),
            ),
            (
                "models",
                "Models folder",
                paths.models_dir.display().to_string(),
            ),
            (
                "runtimes",
                "Runtimes folder",
                paths.runtimes_dir.display().to_string(),
            ),
        ];
        for (key, label, value) in rows {
            let copy_id = format!("app-path-{key}");
            let is_copied = s
                .copied_key
                .as_ref()
                .is_some_and(|(k, _)| k == copy_id.as_str());
            let val_copy = value.clone();
            c = c.child(
                row()
                    .key(format!("app-info-path-{key}"))
                    .w_full()
                    .px(10.0)
                    .py(7.0)
                    .gap(8.0)
                    .center_y()
                    .justify_between()
                    .radius(8.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(text(label).font(font(11.5, 600.0)).color(t.muted))
                            .child(
                                text(value)
                                    .font(font(12.0, 460.0))
                                    .color(t.text)
                                    .truncate()
                                    .w_full(),
                            ),
                    )
                    .child(
                        pill_button(
                            t,
                            format!("copy-app-path-{key}"),
                            if is_copied { "Copied" } else { "Copy" },
                            Some(&icons::COPY),
                            false,
                        )
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.copy_text(copy_id.clone(), val_copy.clone(), tx);
                        }),
                    ),
            );
        }
    } else {
        c = c.child(
            text("Runtime directories populate automatically once the local backend finishes initializing.")
                .font(font(11.5, 440.0))
                .color(t.muted)
                .wrap(),
        );
    }

    c
}

fn components_manager_card(s: &AppState, t: &Theme) -> El {
    let mut c = card(t)
        .gap(8.0)
        .child(section_label(t, "Runtime components & models"));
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
                } else if let Some(dl) = s.quick_extra.downloads.get(&comp.id) {
                    let cancel_cid = comp.id.clone();
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(badge(format!("{}%", dl.percent), t.accent_soft, t.tint))
                        .child(
                            danger_button(
                                t,
                                format!("comp-cancel-{}", comp.id),
                                "Cancel",
                                Some(&icons::X),
                            )
                            .h(28.0)
                            .px(9.0)
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.cancel_component_download(cancel_cid.clone());
                                }
                            }),
                        )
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
