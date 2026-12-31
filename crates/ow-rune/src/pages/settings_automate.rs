//! Settings Home visual tile grid, full Automation (Actions / Hooks / Plugins / API & MCP),
//! Text Transforms CRUD, Storage / Save Folders / Backups / Restore / Import, and all nested
//! settings confirmation & editor modals (`overlay_modal`).

use crate::icons;
use crate::state::{AppState, PersonalizeTab, SettingsGroup, ToastTone};
use crate::state_settings::{
    ActionEditModalState, AutomateTab, BindingHotkeyModalState, FolderPickTarget, HookEditorState,
    McpClientFormat, PendingFolderChange, PluginOptionDraft, ProgramPickTarget, StorageTab,
    plugin_option_drafts,
};
use crate::theme::{Theme, font};
use crate::widgets::{
    badge, card, danger_button, divider, empty_state, icon_button, modal_shell, pill_button,
    scroll_area, section_label, single_line_input, switch,
};
use chrono::{DateTime, Datelike as _, Local, NaiveDate, TimeZone as _, Utc};
use ow_ai::text::transforms::TextTransform;
use ow_app::controller::UiAppSettingsPatch;
use ow_app::controller_hooks::{HookItem, HookKind};
use ow_app::controller_plugins::PluginChange;
use ow_automation::actions::{Action, ActionKind, ActionPreset, ActionShaping};
use ow_automation::hooks::models::{
    FilterKind, FilterStage, ProgramHookConfig, TextFilterConfig, WebhookConfig,
};
use ow_automation::mcp::setup::McpSetupKind;
use ow_db::BackupFrequency;
use ow_platform::hotkeys::ConflictKind;
use rune::{Color, El, TextEdit, Tx, col, el, icon, row, text, text_input};
use std::collections::BTreeMap;

// =============================================================================
// 1. Settings Home Visual Tile Grid (`SettingsHome.tsx` parity)
// =============================================================================

#[must_use]
pub fn settings_home_page(s: &AppState, t: &Theme, wide: bool) -> El {
    let st = &s.settings;
    let installed_models: Vec<_> = s.models.iter().filter(|m| m.installed).collect();
    let total_model_mb: u64 = installed_models.iter().map(|m| m.size_mb).sum();
    let configured_keys = s.api_keys.iter().filter(|k| k.configured).count();
    let mcp_running = s
        .server_statuses
        .as_ref()
        .is_some_and(|sv| sv.mcp_server.running);
    let actions_count = s
        .set_deep
        .action_library
        .as_ref()
        .map_or(s.automation_actions.len(), |lib| lib.actions.len());
    let hooks_count = s
        .hooks_state
        .as_ref()
        .map_or(0, |h| h.webhooks.len() + h.programs.len() + h.filters.len());
    let plugins_count = s.plugins_state.as_ref().map_or(0, |p| p.plugins.len());

    // Privacy "Where" strip items
    let mut local_items = Vec::new();
    let mut cloud_items = Vec::new();
    if st.selected_backend == "remote" {
        local_items.push(format!(
            "Voice ({})",
            st.remote_paired_host.as_deref().unwrap_or("Remote host")
        ));
    } else if st.selected_backend == "openai_api" {
        cloud_items.push("Voice (OpenAI API)".to_string());
    } else {
        local_items.push(format!("Voice ({})", st.selected_backend));
    }
    local_items.push("History & recordings".to_string());
    local_items.push(format!("Rules ({})", s.cleanup_rules.len()));

    if st.cleanup_enabled {
        if st.cleanup_provider == "local-llm" || st.cleanup_provider == "ollama" {
            local_items.push(format!("AI cleanup ({})", st.cleanup_provider));
        } else {
            cloud_items.push(format!("AI cleanup ({})", st.cleanup_provider));
        }
    }
    if st.meeting_insights_enabled {
        cloud_items.push(format!("Meeting AI ({})", st.meeting_llm_provider));
    }

    let mut page = col()
        .key("settings-home-page")
        .w_full()
        .padding(22.0)
        .gap(14.0)
        .child(
            col()
                .gap(4.0)
                .child(text("Settings Home").font(font(18.0, 660.0)).color(t.text))
                .child(
                    text("Quick overview of dictation, privacy boundaries, storage, personalization, and automation.")
                        .font(font(12.5, 420.0))
                        .color(t.muted),
                ),
        );

    if !s.set_deep.whats_new_dismissed {
        page = page.child(
            row()
                .key("home-whats-new")
                .w_full()
                .padding(14.0)
                .gap(12.0)
                .radius(13.0)
                .fill(t.tint)
                .border(1.0, t.accent.alpha(0.4))
                .center_y()
                .justify_between()
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(10.0)
                        .center_y()
                        .child(icon(&icons::SPARKLES, 18.0).color(t.accent_soft))
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(2.0)
                                .child(
                                    text("OpenWhisper Native Rune GPU Edition")
                                        .font(font(13.5, 640.0))
                                        .color(t.text),
                                )
                                .child(
                                    text("In-process speech runtimes, Actions & Hooks, local loopback MCP, encrypted-safe backups, and GPU analytics.")
                                        .font(font(12.0, 420.0))
                                        .color(t.body)
                                        .wrap()
                                        .w_full(),
                                ),
                        ),
                )
                .child(
                    pill_button(t, "home-dismiss-new", "Got it", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.whats_new_dismissed = true),
                ),
        );
    }

    // Privacy "Where" strip
    let where_local = col()
        .grow(1.0)
        .min_w(0.0)
        .padding(12.0)
        .gap(5.0)
        .radius(11.0)
        .fill(t.surface)
        .border(1.0, t.border)
        .child(
            row()
                .gap(7.0)
                .center_y()
                .child(el().size(8.0, 8.0).radius(4.0).fill(t.green))
                .child(
                    text("Stays on this computer")
                        .font(font(12.5, 620.0))
                        .color(t.text),
                ),
        )
        .child(
            text(local_items.join(" · "))
                .font(font(11.5, 430.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        );
    let where_cloud = col()
        .grow(1.0)
        .min_w(0.0)
        .padding(12.0)
        .gap(5.0)
        .radius(11.0)
        .fill(t.surface)
        .border(1.0, t.border)
        .child(
            row()
                .gap(7.0)
                .center_y()
                .child(el().size(8.0, 8.0).radius(4.0).fill(t.amber))
                .child(
                    text("Leaves this computer, only when used")
                        .font(font(12.5, 620.0))
                        .color(t.text),
                ),
        )
        .child(
            text(if cloud_items.is_empty() {
                "Nothing configured to leave this PC".to_string()
            } else {
                cloud_items.join(" · ")
            })
            .font(font(11.5, 430.0))
            .color(t.muted)
            .wrap()
            .w_full(),
        );
    page = page.child(if wide {
        row()
            .w_full()
            .gap(10.0)
            .child(where_local)
            .child(where_cloud)
    } else {
        col()
            .w_full()
            .gap(10.0)
            .child(where_local)
            .child(where_cloud)
    });

    // Quick Actions Strip
    let backup_freq_label = match s.backup_status.as_ref().map(|b| b.frequency) {
        Some(BackupFrequency::Daily) => "Daily",
        Some(BackupFrequency::Weekly) => "Weekly",
        _ => "Manual",
    };
    page = page.child(
        row()
            .w_full()
            .padding(12.0)
            .radius(12.0)
            .fill(t.surface)
            .border(1.0, t.border)
            .center_y()
            .justify_between()
            .gap(8.0)
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(
                        pill_button(
                            t,
                            "home-guided-setup",
                            "Guided Setup",
                            Some(&icons::WAND_SPARKLES),
                            false,
                        )
                        .on_press(|s: &mut AppState| {
                            s.settings_open = false;
                            s.setup_wizard_open = true;
                        }),
                    )
                    .child(
                        pill_button(
                            t,
                            "home-open-stats",
                            "View Stats",
                            Some(&icons::CHART_COLUMN),
                            false,
                        )
                        .on_press(|s: &mut AppState| {
                            s.settings_open = false;
                            s.stats_open = true;
                            if let Some(b) = s.backend.clone() {
                                b.get_usage();
                            }
                        }),
                    )
                    .child(
                        pill_button(
                            t,
                            "home-rules-btn",
                            format!("Rules ({})", s.cleanup_rules.len()),
                            Some(&icons::SPARKLES),
                            false,
                        )
                        .on_press(|s: &mut AppState| {
                            s.set_deep.show_home = false;
                            s.set_deep.personalize_transforms_tab = false;
                            s.settings_group = SettingsGroup::Personalize;
                            s.personalize_tab = PersonalizeTab::CleanupRules;
                        }),
                    ),
            )
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(badge(
                        if mcp_running {
                            format!("MCP :{}", st.mcp_port)
                        } else {
                            "MCP Off".to_string()
                        },
                        if mcp_running { t.green_text } else { t.muted },
                        if mcp_running { t.green_wash } else { t.field },
                    ))
                    .child(badge(
                        format!("Backup: {backup_freq_label}"),
                        t.accent_soft,
                        t.tint,
                    )),
            ),
    );

    // Tile 1: Dictation
    let auto_paste = st.auto_paste;
    let cleanup_on = st.cleanup_enabled;
    let dictation_tile = card(t)
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .child(home_tile_header(t, &icons::MIC, t.accent_soft, "Dictation"))
        .child(home_kv_row(
            t,
            "Record shortcut",
            if st.record_toggle_hotkey.is_empty() {
                "Not set"
            } else {
                &st.record_toggle_hotkey
            },
        ))
        .child(home_kv_row(t, "Speech model", &st.selected_model_id))
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("Auto-paste transcripts")
                        .font(font(12.5, 500.0))
                        .color(t.body),
                )
                .child(switch(
                    t,
                    "home-sw-paste",
                    "Auto-paste",
                    auto_paste,
                    move |s, _| {
                        s.dispatch_patch_settings(UiAppSettingsPatch {
                            auto_paste: Some(!auto_paste),
                            ..Default::default()
                        });
                    },
                )),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("AI text cleanup")
                        .font(font(12.5, 500.0))
                        .color(t.body),
                )
                .child(switch(
                    t,
                    "home-sw-clean",
                    "AI cleanup",
                    cleanup_on,
                    move |s, _| {
                        s.dispatch_patch_settings(UiAppSettingsPatch {
                            cleanup_enabled: Some(!cleanup_on),
                            ..Default::default()
                        });
                    },
                )),
        )
        .child(divider(t))
        .child(home_jump_row(
            t,
            "home-go-audio",
            "Audio, Speech & AI Settings",
            |s| {
                s.set_deep.show_home = false;
                s.settings_group = SettingsGroup::AudioSpeech;
            },
        ));

    // Tile 2: Storage & Models (with proportional bar using grow() — never w_pct!)
    let mut storage_bar = row().w_full().h(10.0).gap(2.0).radius(5.0).fill(t.field);
    if installed_models.is_empty() {
        storage_bar = storage_bar.child(el().grow(1.0).h(10.0).radius(5.0).fill(t.border));
    } else {
        let sum_mb = total_model_mb.max(1) as f32;
        for (idx, m) in installed_models.iter().enumerate() {
            let color = match idx % 4 {
                0 => t.accent,
                1 => t.green,
                2 => t.purple,
                _ => t.amber,
            };
            let weight = (m.size_mb.max(1) as f32 / sum_mb).max(0.05);
            storage_bar = storage_bar.child(
                el().key(format!("home-mod-seg-{}", m.id))
                    .grow(weight)
                    .h(10.0)
                    .radius(4.0)
                    .fill(color),
            );
        }
    }
    let storage_tile = card(t)
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .child(home_tile_header(
            t,
            &icons::HARD_DRIVE,
            t.accent_soft,
            "Storage & Backups",
        ))
        .child(
            col()
                .gap(3.0)
                .child(
                    text(format!("{total_model_mb} MB of speech models"))
                        .font(font(14.0, 650.0))
                        .color(t.text),
                )
                .child(
                    text(format!(
                        "{} of {} models installed · {} MB local DB/audio",
                        installed_models.len(),
                        s.models.len(),
                        s.stats.storage_used_mb
                    ))
                    .font(font(11.5, 420.0))
                    .color(t.muted),
                ),
        )
        .child(storage_bar)
        .child(home_kv_row(t, "Backup schedule", backup_freq_label))
        .child(divider(t))
        .child(home_jump_row(
            t,
            "home-go-storage",
            "Save Folders, Backups & Updates",
            |s| {
                s.set_deep.show_home = false;
                s.settings_group = SettingsGroup::StorageUpdates;
                if let Some(b) = s.backend.clone() {
                    b.refresh_save_folders();
                    b.refresh_backup_deep();
                }
            },
        ));

    // Tile 3: Personalize
    let personalize_tile = card(t)
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .child(home_tile_header(
            t,
            &icons::BOOK,
            t.purple_text,
            "Personalize",
        ))
        .child(home_kv_row(
            t,
            "Dictionary",
            &format!("{} custom words", s.dictionary.len()),
        ))
        .child(home_kv_row(
            t,
            "Snippets",
            &format!("{} voice triggers", s.snippets.len()),
        ))
        .child(home_kv_row(
            t,
            "Text transforms",
            &format!("{} saved rewrites", s.set_deep.transforms.len()),
        ))
        .child(home_kv_row(
            t,
            "Cleanup profiles",
            &format!("{} profiles", s.profiles.len()),
        ))
        .child(divider(t))
        .child(home_jump_row(
            t,
            "home-go-pers",
            "Dictionary, Snippets, Styles & Transforms",
            |s| {
                s.set_deep.show_home = false;
                s.settings_group = SettingsGroup::Personalize;
                if let Some(b) = s.backend.clone() {
                    b.list_transforms();
                }
            },
        ));

    // Tile 4: Automation & MCP
    let automate_tile = card(t)
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .child(home_tile_header(
            t,
            &icons::ZAP,
            t.green_text,
            "Automation & MCP",
        ))
        .child(home_kv_row(
            t,
            "Actions",
            &format!("{actions_count} configured"),
        ))
        .child(home_kv_row(t, "Hooks", &format!("{hooks_count} active")))
        .child(home_kv_row(
            t,
            "Plugins",
            &format!("{plugins_count} installed"),
        ))
        .child(home_kv_row(
            t,
            "Local MCP server",
            if mcp_running { "Running" } else { "Stopped" },
        ))
        .child(divider(t))
        .child(home_jump_row(
            t,
            "home-go-auto",
            "Actions, Hooks, Plugins & MCP Setup",
            |s| {
                s.set_deep.show_home = false;
                s.settings_group = SettingsGroup::Automation;
                if let Some(b) = s.backend.clone() {
                    b.action_library();
                    b.get_hooks();
                    b.get_plugins();
                    b.preview_mcp_setup(s.set_deep.mcp_format.setup_kind());
                }
            },
        ));

    // Tile 5: Meetings & Appearance
    let mtg_notes = st.meeting_auto_notes;
    let meetings_tile = card(t)
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .child(home_tile_header(
            t,
            &icons::USERS,
            t.amber_text,
            "Meetings & Guide",
        ))
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("Auto-generate meeting notes")
                        .font(font(12.5, 500.0))
                        .color(t.body),
                )
                .child(switch(
                    t,
                    "home-sw-mtg",
                    "Meeting notes",
                    mtg_notes,
                    move |s, _| {
                        s.dispatch_patch_settings(UiAppSettingsPatch {
                            meeting_auto_notes: Some(!mtg_notes),
                            ..Default::default()
                        });
                    },
                )),
        )
        .child(home_kv_row(
            t,
            "Call detection apps",
            &format!("{} rules", s.call_app_rules.len()),
        ))
        .child(home_kv_row(
            t,
            "Walkthrough export",
            &st.walkthrough_default_export,
        ))
        .child(divider(t))
        .child(home_jump_row(
            t,
            "home-go-mtg",
            "Meetings & Walkthrough Settings",
            |s| {
                s.set_deep.show_home = false;
                s.settings_group = SettingsGroup::MeetingsWalkthrough;
            },
        ));

    // Tile 6: App, Look & Remote
    let app_tile = card(t)
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .child(home_tile_header(
            t,
            &icons::SLIDERS_HORIZONTAL,
            t.muted,
            "App, Look & Remote",
        ))
        .child(home_kv_row(t, "Theme", &st.theme_mode))
        .child(home_kv_row(t, "Overlay look", &st.overlay_look))
        .child(home_kv_row(
            t,
            "Remote host",
            st.remote_paired_host.as_deref().unwrap_or("Local only"),
        ))
        .child(divider(t))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    pill_button(
                        t,
                        "home-go-look",
                        "Overlay & Look",
                        Some(&icons::SPARKLES),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        s.set_deep.show_home = false;
                        s.settings_group = SettingsGroup::Appearance;
                    }),
                )
                .child(
                    pill_button(t, "home-go-rem", "Remote Engine", Some(&icons::WIFI), false)
                        .on_press(|s: &mut AppState| {
                            s.set_deep.show_home = false;
                            s.settings_group = SettingsGroup::Remote;
                        }),
                ),
        );

    if wide {
        page = page
            .child(
                row()
                    .w_full()
                    .gap(12.0)
                    .child(dictation_tile)
                    .child(storage_tile),
            )
            .child(
                row()
                    .w_full()
                    .gap(12.0)
                    .child(personalize_tile)
                    .child(automate_tile),
            )
            .child(
                row()
                    .w_full()
                    .gap(12.0)
                    .child(meetings_tile)
                    .child(app_tile),
            );
    } else {
        page = page
            .child(dictation_tile)
            .child(storage_tile)
            .child(personalize_tile)
            .child(automate_tile)
            .child(meetings_tile)
            .child(app_tile);
    }

    page.child(
        text(format!(
            "API keys: {configured_keys} configured · Runtime: {} ({}) · Missing models: {}",
            s.runtime_status.runtime_name, s.runtime_status.device_active, st.hf_access_policy
        ))
        .font(font(11.5, 430.0))
        .color(t.faint),
    )
}

fn home_tile_header(t: &Theme, ic: &'static rune::Icon, tone: Color, title: &'static str) -> El {
    row()
        .gap(8.0)
        .center_y()
        .child(icon(ic, 16.0).color(tone))
        .child(text(title).font(font(14.5, 650.0)).color(t.text))
}

fn home_kv_row(t: &Theme, label: &str, value: &str) -> El {
    row()
        .w_full()
        .center_y()
        .justify_between()
        .gap(8.0)
        .child(
            text(label.to_string())
                .font(font(12.5, 460.0))
                .color(t.muted),
        )
        .child(
            text(value.to_string())
                .font(font(12.5, 600.0))
                .color(t.text)
                .truncate(),
        )
}

fn home_jump_row(
    t: &Theme,
    key: &'static str,
    label: &'static str,
    on_press: fn(&mut AppState),
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .w_full()
        .py(4.0)
        .center_y()
        .justify_between()
        .hover_fill(t.hover)
        .radius(7.0)
        .px(6.0)
        .on_press(on_press)
        .child(text(label).font(font(12.5, 580.0)).color(t.accent_soft))
        .child(icon(&icons::CHEVRON_RIGHT, 14.0).color(t.accent_soft))
}

// =============================================================================
// 2. Full Automation Page (Actions / Hooks / Plugins / API & MCP)
// =============================================================================

#[must_use]
pub fn automation_deep_page(s: &AppState, t: &Theme, wide: bool) -> El {
    let tab = s.set_deep.automate_tab;
    let actions_n = s
        .set_deep
        .action_library
        .as_ref()
        .map_or(s.automation_actions.len(), |l| l.actions.len());
    let hooks_n = s
        .hooks_state
        .as_ref()
        .map_or(0, |h| h.webhooks.len() + h.programs.len() + h.filters.len());
    let plugins_n = s.plugins_state.as_ref().map_or(0, |p| p.plugins.len());
    let mcp_on = s
        .server_statuses
        .as_ref()
        .is_some_and(|st| st.mcp_server.running);

    let mut tab_bar = row().w_full().gap(8.0);
    for candidate in AutomateTab::ALL {
        let on = tab == candidate;
        let lbl = match candidate {
            AutomateTab::Actions => format!("Actions ({actions_n})"),
            AutomateTab::Hooks => format!("Hooks ({hooks_n})"),
            AutomateTab::Plugins => format!("Plugins ({plugins_n})"),
            AutomateTab::Mcp => {
                if mcp_on {
                    "API & MCP · On".to_string()
                } else {
                    "API & MCP".to_string()
                }
            }
        };
        let ic = match candidate {
            AutomateTab::Actions => &icons::ZAP,
            AutomateTab::Hooks => &icons::TERMINAL,
            AutomateTab::Plugins => &icons::PLUG,
            AutomateTab::Mcp => &icons::SERVER,
        };
        tab_bar = tab_bar.child(
            pill_button(
                t,
                format!("auto-tab-{}", candidate.label()),
                lbl,
                Some(ic),
                on,
            )
            .on_press(move |s: &mut AppState| {
                s.set_deep.automate_tab = candidate;
                if let Some(b) = s.backend.clone() {
                    match candidate {
                        AutomateTab::Actions => {
                            b.action_library();
                            b.refresh_voice_routing_status();
                        }
                        AutomateTab::Hooks => b.get_hooks(),
                        AutomateTab::Plugins => b.get_plugins(),
                        AutomateTab::Mcp => {
                            b.refresh_core_settings();
                            b.preview_mcp_setup(s.set_deep.mcp_format.setup_kind());
                        }
                    }
                }
            }),
        );
    }

    let body = match tab {
        AutomateTab::Actions => actions_tab_view(s, t),
        AutomateTab::Hooks => hooks_tab_view(s, t),
        AutomateTab::Plugins => plugins_tab_view(s, t),
        AutomateTab::Mcp => mcp_tab_view(s, t, wide),
    };

    col()
        .key("settings-page-automation-deep")
        .w_full()
        .padding(22.0)
        .gap(14.0)
        .child(
            col()
                .gap(4.0)
                .child(
                    text("Automation, Actions, Hooks, Plugins & MCP")
                        .font(font(18.0, 650.0))
                        .color(t.text),
                )
                .child(
                    text("Send dictated words to coding agents, webhooks, programs, Python plugins, and local MCP assistants.")
                        .font(font(12.5, 420.0))
                        .color(t.muted),
                ),
        )
        .child(tab_bar)
        .child(body)
}

fn actions_tab_view(s: &AppState, t: &Theme) -> El {
    let actions: Vec<Action> = if let Some(lib) = &s.set_deep.action_library {
        lib.actions.clone()
    } else {
        s.automation_actions
            .iter()
            .map(|a| a.to_action().normalized())
            .collect()
    };

    let special_agent = actions
        .iter()
        .find(|a| a.id == "agent" && a.kind == ActionKind::InstalledAgent)
        .cloned();
    let other_actions: Vec<Action> = actions
        .iter()
        .filter(|a| !(a.id == "agent" && a.kind == ActionKind::InstalledAgent))
        .cloned()
        .collect();

    let mut out = col().w_full().gap(12.0);

    // 1. Dedicated Agent Hotkey Card
    out = out.child(agent_hotkey_card(s, t, special_agent.as_ref()));

    // 2. Saved Actions List
    let mut list_card = card(t).gap(10.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "YOUR AUTOMATION ACTIONS"))
            .child(
                row()
                    .gap(6.0)
                    .child(
                        pill_button(t, "act-refresh", "Refresh", Some(&icons::REFRESH), false)
                            .on_press(|s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.action_library();
                                }
                            }),
                    )
                    .child(
                        pill_button(
                            t,
                            "act-open-gallery",
                            "From Preset…",
                            Some(&icons::SPARKLES),
                            false,
                        )
                        .on_press(|s: &mut AppState| {
                            s.set_deep.action_gallery_open = true;
                            if let Some(b) = s.backend.clone() {
                                b.action_library();
                            }
                        }),
                    )
                    .child(
                        pill_button(
                            t,
                            "act-create-custom",
                            "New Action",
                            Some(&icons::PLUS),
                            true,
                        )
                        .on_press(|s: &mut AppState| {
                            let blank = Action {
                                id: String::new(),
                                name: String::new(),
                                kind: ActionKind::Webhook,
                                params: BTreeMap::new(),
                                hotkey: String::new(),
                                shaping: ActionShaping::Cleanup,
                                spoken_names: Vec::new(),
                                description: String::new(),
                                enabled: true,
                            };
                            s.set_deep.action_draft =
                                Some(ActionEditModalState::from_action(blank, None));
                        }),
                    ),
            ),
    );

    if other_actions.is_empty() {
        list_card = list_card.child(empty_state(
            t,
            &icons::ZAP,
            "No custom actions yet",
            "Create webhooks, local program runners, web links, or coding-agent handoffs from presets.",
        ));
    } else {
        for act in other_actions {
            let act_edit = act.clone();
            let toggle_id = act.id.clone();
            let cur_enabled = act.enabled;
            let del_id = act.id.clone();
            let del_name = act.name.clone();
            let bind_id = act.id.clone();
            let bind_name = act.name.clone();
            let bind_hk = act.hotkey.clone();
            let summary = describe_action(&act);

            list_card = list_card.child(
                row()
                    .key(format!("auto-act-{}", act.id))
                    .w_full()
                    .padding(11.0)
                    .gap(10.0)
                    .center_y()
                    .justify_between()
                    .radius(10.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(3.0)
                            .child(
                                row()
                                    .gap(6.0)
                                    .center_y()
                                    .child(
                                        text(act.name.clone())
                                            .font(font(13.5, 620.0))
                                            .color(t.text),
                                    )
                                    .child(badge(act.kind.wire_name(), t.accent_soft, t.tint))
                                    .child(if !act.hotkey.is_empty() {
                                        badge(act.hotkey.clone(), t.text, t.surface)
                                    } else {
                                        el()
                                    })
                                    .child(if let Some(first_spoken) = act.spoken_names.first() {
                                        badge(
                                            format!("Say \"{first_spoken}\""),
                                            t.purple_text,
                                            t.purple_wash,
                                        )
                                    } else {
                                        el()
                                    }),
                            )
                            .child(
                                text(summary)
                                    .font(font(12.0, 420.0))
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
                                format!("act-tog-{}", act.id),
                                format!("Enable {}", act.name),
                                act.enabled,
                                move |s, _| {
                                    if let Some(b) = s.backend.clone() {
                                        b.set_action_enabled(toggle_id.clone(), !cur_enabled);
                                        b.action_library();
                                    }
                                },
                            ))
                            .child(
                                icon_button(
                                    t,
                                    format!("act-hk-{}", act.id),
                                    "Set shortcut",
                                    &icons::KEYBOARD,
                                    t.muted,
                                    28.0,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        if let Some(b) = s.backend.clone() {
                                            b.set_hotkey_capture(true);
                                        }
                                        s.set_deep.binding_hotkey_modal =
                                            Some(BindingHotkeyModalState {
                                                kind: ConflictKind::Action,
                                                id: bind_id.clone(),
                                                label: format!("Action: {bind_name}"),
                                                input: TextEdit::new(&bind_hk),
                                                error: None,
                                                saving: false,
                                            });
                                    },
                                ),
                            )
                            .child(
                                pill_button(
                                    t,
                                    format!("act-edit-{}", act.id),
                                    "Edit",
                                    Some(&icons::EDIT),
                                    false,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        s.set_deep.action_draft =
                                            Some(ActionEditModalState::from_action(
                                                act_edit.clone(),
                                                Some(act_edit.clone()),
                                            ));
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
                                        s.set_deep.action_delete_confirm =
                                            Some((del_id.clone(), del_name.clone()));
                                    },
                                ),
                            ),
                    ),
            );
        }
    }
    out = out.child(list_card);

    // 3. Route by Voice Card
    let vr_enabled = s.set_deep.core_bool("voice_routing_enabled", false);
    let vr_msg = if vr_enabled {
        s.quick_extra
            .voice_routing
            .as_ref()
            .map(|r| r.message.clone())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| "Voice routing ready.".to_string())
    } else {
        "Route by voice is off.".to_string()
    };
    out = out.child(
        card(t)
            .gap(8.0)
            .child(section_label(t, "ROUTE BY VOICE"))
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .gap(12.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                text("Route dictation to actions by spoken name")
                                    .font(font(13.0, 560.0))
                                    .color(t.text),
                            )
                            .child(
                                text(vr_msg)
                                    .font(font(12.0, 420.0))
                                    .color(t.muted)
                                    .wrap()
                                    .w_full(),
                            ),
                    )
                    .child(switch(
                        t,
                        "act-vr-sw",
                        "Route by voice",
                        vr_enabled,
                        move |s, _| {
                            if let Some(b) = s.backend.clone() {
                                b.patch_core_bool("voice_routing_enabled", !vr_enabled);
                            } else {
                                s.set_deep.core.insert(
                                    "voice_routing_enabled".into(),
                                    serde_json::Value::Bool(!vr_enabled),
                                );
                            }
                        },
                    )),
            )
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(
                        text("Route by voice shortcut")
                            .font(font(12.5, 480.0))
                            .color(t.muted),
                    )
                    .child(badge(
                        if s.settings.route_by_voice_hotkey.is_empty() {
                            "Not set".to_string()
                        } else {
                            s.settings.route_by_voice_hotkey.clone()
                        },
                        t.text,
                        t.field,
                    )),
            ),
    );

    out
}

fn agent_hotkey_card(s: &AppState, t: &Theme, existing: Option<&Action>) -> El {
    let paired_host = s
        .remote_status
        .as_ref()
        .and_then(|r| r.paired_host_name.clone())
        .or_else(|| s.settings.remote_paired_host.clone())
        .filter(|h| !h.trim().is_empty());

    let mut c = card(t).gap(10.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(icon(&icons::WAND_SPARKLES, 16.0).color(t.purple_text))
                    .child(
                        col()
                            .gap(2.0)
                            .child(
                                text(
                                    existing
                                        .map(|a| a.name.clone())
                                        .unwrap_or_else(|| "Agent Hotkey".to_string()),
                                )
                                .font(font(14.0, 650.0))
                                .color(t.text),
                            )
                            .child(
                                text(
                                    existing
                                        .map(describe_action)
                                        .unwrap_or_else(|| {
                                            "Press a shortcut, say what you need, and hand off to your coding agent."
                                                .to_string()
                                        }),
                                )
                                .font(font(12.0, 420.0))
                                .color(t.muted),
                            ),
                    ),
            )
            .child(if let Some(a) = existing {
                let id = a.id.clone();
                let en = a.enabled;
                switch(t, "agent-hk-en", "Agent hotkey enabled", en, move |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.set_action_enabled(id.clone(), !en);
                        b.action_library();
                    }
                })
            } else {
                pill_button(t, "agent-scan", "Rescan", Some(&icons::REFRESH), false).on_press(
                    |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.action_library();
                        }
                    },
                )
            }),
    );

    if let Some(act) = existing {
        let act_try = act.clone();
        let act_cust = act.clone();
        let del_id = act.id.clone();
        let del_name = act.name.clone();
        let active_trial = s.set_deep.active_action_trial.clone();

        c = c.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(if let Some(handle) = active_trial {
                    danger_button(t, "agent-stop-try", "Stop Test", Some(&icons::SQUARE)).on_press(
                        move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.cancel_action_trial(handle.clone());
                            } else {
                                s.set_deep.active_action_trial = None;
                            }
                        },
                    )
                } else {
                    pill_button(t, "agent-try", "Try It", Some(&icons::PLAY), false).on_press(
                        move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                s.set_deep.agent_card_message = Some("Trying agent…".into());
                                b.try_action_edit(
                                    ow_automation::actions::desktop::ActionEdit {
                                        baseline: Some(act_try.clone()),
                                        draft: act_try.clone(),
                                    },
                                    "Say hello in one short sentence.".to_string(),
                                    None,
                                );
                            }
                        },
                    )
                })
                .child(
                    pill_button(t, "agent-customize", "Customize", Some(&icons::EDIT), false)
                        .on_press(move |s: &mut AppState| {
                            s.set_deep.action_draft = Some(ActionEditModalState::from_action(
                                act_cust.clone(),
                                Some(act_cust.clone()),
                            ));
                        }),
                )
                .child(
                    danger_button(t, "agent-remove", "Remove", Some(&icons::TRASH)).on_press(
                        move |s: &mut AppState| {
                            s.set_deep.action_delete_confirm =
                                Some((del_id.clone(), del_name.clone()));
                        },
                    ),
                )
                .child(el().grow(1.0))
                .child(badge(
                    if act.hotkey.is_empty() {
                        "No shortcut".to_string()
                    } else {
                        act.hotkey.clone()
                    },
                    t.accent_soft,
                    t.tint,
                )),
        );
        if let Some(msg) = &s.set_deep.agent_card_message {
            c = c.child(
                text(msg.clone())
                    .font(font(12.0, 460.0))
                    .color(t.muted)
                    .wrap()
                    .w_full(),
            );
        }
    } else {
        let mut agent_choices = row().w_full().gap(8.0);
        for (aid, label) in [
            ("claude_code", "Claude Code"),
            ("codex", "Codex"),
            ("opencode_cli", "OpenCode"),
        ] {
            let found = s
                .installed_agents
                .iter()
                .any(|a| (a.id == aid || a.id == format!("{aid}-cli")) && a.available);
            let on = s.set_deep.selected_agent_choice == aid;
            agent_choices = agent_choices.child(
                col()
                    .key(format!("ag-pick-{aid}"))
                    .role("radio")
                    .label(label)
                    .checked(on)
                    .focusable(true)
                    .grow(1.0)
                    .min_w(0.0)
                    .padding(10.0)
                    .gap(3.0)
                    .radius(9.0)
                    .fill(if on { t.tint } else { t.field })
                    .border(1.0, if on { t.accent.alpha(0.6) } else { t.border })
                    .on_press(move |s: &mut AppState| {
                        s.set_deep.selected_agent_choice = aid.to_string();
                    })
                    .child(text(label).font(font(12.5, 620.0)).color(t.text))
                    .child(
                        text(if found { "Installed" } else { "Not detected" })
                            .font(font(11.0, 440.0))
                            .color(if found { t.green_text } else { t.faint }),
                    ),
            );
        }
        if let Some(host) = &paired_host {
            let on = s.set_deep.selected_agent_choice == "remote_host";
            agent_choices = agent_choices.child(
                col()
                    .key("ag-pick-remote_host")
                    .role("radio")
                    .label("Paired host")
                    .checked(on)
                    .focusable(true)
                    .grow(1.0)
                    .min_w(0.0)
                    .padding(10.0)
                    .gap(3.0)
                    .radius(9.0)
                    .fill(if on { t.tint } else { t.field })
                    .border(1.0, if on { t.accent.alpha(0.6) } else { t.border })
                    .on_press(|s: &mut AppState| {
                        s.set_deep.selected_agent_choice = "remote_host".to_string();
                    })
                    .child(text("Paired host").font(font(12.5, 620.0)).color(t.text))
                    .child(
                        text(host.clone())
                            .font(font(11.0, 440.0))
                            .color(t.muted)
                            .truncate(),
                    ),
            );
        }
        let chosen = s.set_deep.selected_agent_choice.clone();
        c = c.child(agent_choices).child(
            row().w_full().justify_end().child(
                pill_button(
                    t,
                    "agent-setup-btn",
                    "Set Up Agent Action",
                    Some(&icons::PLUS),
                    true,
                )
                .on_press(move |s: &mut AppState| {
                    let mut params = BTreeMap::new();
                    let mode = if chosen == "remote_host" {
                        "ask"
                    } else {
                        "handoff"
                    };
                    params.insert("agent".into(), serde_json::Value::String(chosen.clone()));
                    params.insert("mode".into(), serde_json::Value::String(mode.into()));
                    params.insert(
                        "output".into(),
                        serde_json::Value::String("scratchpad".into()),
                    );
                    let draft = Action {
                        id: "agent".to_string(),
                        name: "Agent hotkey".to_string(),
                        kind: ActionKind::InstalledAgent,
                        params,
                        hotkey: String::new(),
                        shaping: ActionShaping::Cleanup,
                        spoken_names: vec![agent_label(&chosen).to_string()],
                        description: format!("Coding tasks for {}", agent_label(&chosen)),
                        enabled: true,
                    };
                    s.set_deep.action_draft = Some(ActionEditModalState::from_action(draft, None));
                }),
            ),
        );
    }
    c
}

fn hooks_tab_view(s: &AppState, t: &Theme) -> El {
    let hooks = s.hooks_state.as_ref();

    let mut out = col().w_full().gap(12.0);

    // Webhooks Section
    let mut wh_card = card(t).gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(
                col()
                    .gap(2.0)
                    .child(section_label(t, "WEBHOOKS"))
                    .child(
                        text("Send signed HTTP event deliveries when transcriptions, meetings, or walkthroughs finish.")
                            .font(font(12.0, 420.0))
                            .color(t.muted),
                    ),
            )
            .child(
                pill_button(t, "hook-add-wh", "Add Webhook", Some(&icons::PLUS), true).on_press(
                    |s: &mut AppState| {
                        s.set_deep.hook_editor = Some(HookEditorState::new_blank(HookKind::Webhook));
                    },
                ),
            ),
    );
    if let Some(h) = hooks
        && !h.webhooks.is_empty()
    {
        for wh in &h.webhooks {
            let last = h.recent.get(&wh.id).and_then(|r| r.first());
            let edit_wh = wh.clone();
            let toggle_wh = wh.clone();
            let test_id = wh.id.clone();
            let testing = s.set_deep.hook_testing_id.as_deref() == Some(wh.id.as_str());
            wh_card = wh_card.child(
                row()
                    .key(format!("hk-wh-{}", wh.id))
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
                            .gap(3.0)
                            .child(
                                row()
                                    .gap(6.0)
                                    .center_y()
                                    .child(
                                        text(wh.name.clone()).font(font(13.0, 620.0)).color(t.text),
                                    )
                                    .child(if wh.url.trim_start().starts_with("http://") {
                                        badge("Unencrypted HTTP", t.amber_text, t.amber_wash)
                                    } else {
                                        el()
                                    })
                                    .child(if let Some(r) = last {
                                        badge(
                                            r.message.clone(),
                                            if r.ok { t.green_text } else { t.red_text },
                                            if r.ok { t.green_wash } else { t.red_wash },
                                        )
                                    } else {
                                        el()
                                    }),
                            )
                            .child(
                                text(wh.url.clone())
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
                            .child(
                                pill_button(
                                    t,
                                    format!("hk-wh-test-{}", wh.id),
                                    if testing { "Testing…" } else { "Test" },
                                    Some(&icons::PLAY),
                                    false,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        s.set_deep.hook_testing_id = Some(test_id.clone());
                                        if let Some(b) = s.backend.clone() {
                                            b.test_hook(HookKind::Webhook, test_id.clone());
                                        }
                                    },
                                ),
                            )
                            .child(
                                pill_button(
                                    t,
                                    format!("hk-wh-ed-{}", wh.id),
                                    "Edit",
                                    Some(&icons::EDIT),
                                    false,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        s.set_deep.hook_editor = Some(HookEditorState {
                                            kind: HookKind::Webhook,
                                            id: edit_wh.id.clone(),
                                            name: TextEdit::new(&edit_wh.name),
                                            url: TextEdit::new(&edit_wh.url),
                                            program: TextEdit::new(""),
                                            args: TextEdit::new(""),
                                            timeout: TextEdit::new("30"),
                                            filter_kind: FilterKind::Http,
                                            filter_stage: FilterStage::AfterCleanup,
                                            events: edit_wh.events.clone(),
                                            enabled: edit_wh.enabled,
                                            error: None,
                                            saving: false,
                                            confirm_rotate_secret: false,
                                        });
                                    },
                                ),
                            )
                            .child(switch(
                                t,
                                format!("hk-wh-en-{}", wh.id),
                                format!("Enable {}", wh.name),
                                wh.enabled,
                                move |s, _| {
                                    let mut updated = toggle_wh.clone();
                                    updated.enabled = !updated.enabled;
                                    if let Some(b) = s.backend.clone() {
                                        b.save_hook(HookItem::Webhook(updated));
                                    }
                                },
                            )),
                    ),
            );
        }
    } else {
        wh_card = wh_card.child(
            text("No webhooks configured yet.")
                .font(font(12.0, 420.0))
                .color(t.faint),
        );
    }
    out = out.child(wh_card);

    // Program Hooks Section
    let mut prog_card = card(t).gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(
                col()
                    .gap(2.0)
                    .child(section_label(t, "PROGRAM HOOKS"))
                    .child(
                        text("Run a local executable directly without a shell; JSON events arrive on stdin.")
                            .font(font(12.0, 420.0))
                            .color(t.muted),
                    ),
            )
            .child(
                pill_button(t, "hook-add-prog", "Add Program", Some(&icons::PLUS), false)
                    .on_press(|s: &mut AppState| {
                        s.set_deep.hook_editor = Some(HookEditorState::new_blank(HookKind::Program));
                    }),
            ),
    );
    if let Some(h) = hooks
        && !h.programs.is_empty()
    {
        for p in &h.programs {
            let last = h.recent.get(&p.id).and_then(|r| r.first());
            let edit_p = p.clone();
            let toggle_p = p.clone();
            let test_id = p.id.clone();
            let testing = s.set_deep.hook_testing_id.as_deref() == Some(p.id.as_str());
            prog_card = prog_card.child(
                row()
                    .key(format!("hk-pr-{}", p.id))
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
                            .gap(3.0)
                            .child(
                                row()
                                    .gap(6.0)
                                    .center_y()
                                    .child(
                                        text(p.name.clone()).font(font(13.0, 620.0)).color(t.text),
                                    )
                                    .child(if let Some(r) = last {
                                        badge(
                                            r.message.clone(),
                                            if r.ok { t.green_text } else { t.red_text },
                                            if r.ok { t.green_wash } else { t.red_wash },
                                        )
                                    } else {
                                        el()
                                    }),
                            )
                            .child(
                                text(p.program.clone())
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
                            .child(
                                pill_button(
                                    t,
                                    format!("hk-pr-test-{}", p.id),
                                    if testing { "Testing…" } else { "Test" },
                                    Some(&icons::PLAY),
                                    false,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        s.set_deep.hook_testing_id = Some(test_id.clone());
                                        if let Some(b) = s.backend.clone() {
                                            b.test_hook(HookKind::Program, test_id.clone());
                                        }
                                    },
                                ),
                            )
                            .child(
                                pill_button(
                                    t,
                                    format!("hk-pr-ed-{}", p.id),
                                    "Edit",
                                    Some(&icons::EDIT),
                                    false,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        s.set_deep.hook_editor = Some(HookEditorState {
                                            kind: HookKind::Program,
                                            id: edit_p.id.clone(),
                                            name: TextEdit::new(&edit_p.name),
                                            url: TextEdit::new(""),
                                            program: TextEdit::new(&edit_p.program),
                                            args: TextEdit::new(edit_p.args.join("\n")),
                                            timeout: TextEdit::new(edit_p.timeout_s.to_string()),
                                            filter_kind: FilterKind::Program,
                                            filter_stage: FilterStage::AfterCleanup,
                                            events: edit_p.events.clone(),
                                            enabled: edit_p.enabled,
                                            error: None,
                                            saving: false,
                                            confirm_rotate_secret: false,
                                        });
                                    },
                                ),
                            )
                            .child(switch(
                                t,
                                format!("hk-pr-en-{}", p.id),
                                format!("Enable {}", p.name),
                                p.enabled,
                                move |s, _| {
                                    let mut updated = toggle_p.clone();
                                    updated.enabled = !updated.enabled;
                                    if let Some(b) = s.backend.clone() {
                                        b.save_hook(HookItem::Program(updated));
                                    }
                                },
                            )),
                    ),
            );
        }
    } else {
        prog_card = prog_card.child(
            text("No program hooks configured yet.")
                .font(font(12.0, 420.0))
                .color(t.faint),
        );
    }
    out = out.child(prog_card);

    // Text Filters Section
    let mut flt_card = card(t).gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(
                col()
                    .gap(2.0)
                    .child(section_label(t, "TEXT FILTERS"))
                    .child(
                        text("Transform dictated words before pasting via HTTP or local executable. Fails safe.")
                            .font(font(12.0, 420.0))
                            .color(t.muted),
                    ),
            )
            .child(
                pill_button(t, "hook-add-flt", "Add Filter", Some(&icons::PLUS), false).on_press(
                    |s: &mut AppState| {
                        s.set_deep.hook_editor = Some(HookEditorState::new_blank(HookKind::Filter));
                    },
                ),
            ),
    );
    if let Some(h) = hooks
        && !h.filters.is_empty()
    {
        for f in &h.filters {
            let edit_f = f.clone();
            let toggle_f = f.clone();
            let target = match f.kind {
                FilterKind::Http => &f.url,
                FilterKind::Program => &f.program,
            };
            let stage_lbl = match f.stage {
                FilterStage::BeforeCleanup => "Before cleanup",
                FilterStage::AfterCleanup => "After cleanup",
            };
            flt_card = flt_card.child(
                row()
                    .key(format!("hk-fl-{}", f.id))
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
                                        text(f.name.clone()).font(font(13.0, 620.0)).color(t.text),
                                    )
                                    .child(badge(stage_lbl, t.purple_text, t.purple_wash)),
                            )
                            .child(
                                text(target.clone())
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
                            .child(
                                pill_button(
                                    t,
                                    format!("hk-fl-ed-{}", f.id),
                                    "Edit",
                                    Some(&icons::EDIT),
                                    false,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        s.set_deep.hook_editor = Some(HookEditorState {
                                            kind: HookKind::Filter,
                                            id: edit_f.id.clone(),
                                            name: TextEdit::new(&edit_f.name),
                                            url: TextEdit::new(&edit_f.url),
                                            program: TextEdit::new(&edit_f.program),
                                            args: TextEdit::new(edit_f.args.join("\n")),
                                            timeout: TextEdit::new(edit_f.timeout_ms.to_string()),
                                            filter_kind: edit_f.kind,
                                            filter_stage: edit_f.stage,
                                            events: Vec::new(),
                                            enabled: edit_f.enabled,
                                            error: None,
                                            saving: false,
                                            confirm_rotate_secret: false,
                                        });
                                    },
                                ),
                            )
                            .child(switch(
                                t,
                                format!("hk-fl-en-{}", f.id),
                                format!("Enable {}", f.name),
                                f.enabled,
                                move |s, _| {
                                    let mut updated = toggle_f.clone();
                                    updated.enabled = !updated.enabled;
                                    if let Some(b) = s.backend.clone() {
                                        b.save_hook(HookItem::Filter(updated));
                                    }
                                },
                            )),
                    ),
            );
        }
    } else {
        flt_card = flt_card.child(
            text("No text filters configured yet.")
                .font(font(12.0, 420.0))
                .color(t.faint),
        );
    }
    out.child(flt_card)
}

fn plugins_tab_view(s: &AppState, t: &Theme) -> El {
    let state = s.plugins_state.as_ref();
    let paused = state.is_some_and(|p| p.paused);
    let plugins = state.map(|p| p.plugins.as_slice()).unwrap_or(&[]);
    let any_enabled = plugins.iter().any(|p| p.plugin.enabled);

    let mut out = col().w_full().gap(12.0);

    if paused {
        out = out.child(
            row()
                .w_full()
                .padding(12.0)
                .gap(10.0)
                .radius(10.0)
                .fill(t.amber_wash)
                .border(1.0, t.amber.alpha(0.5))
                .child(icon(&icons::WARNING, 16.0).color(t.amber))
                .child(
                    text("Plugins are paused by OPENWHISPER_DISABLE_PLUGINS. Restart without that variable to run them.")
                        .font(font(12.5, 520.0))
                        .color(t.amber_text)
                        .wrap()
                        .grow(1.0),
                ),
        );
    }

    // Add Plugin Card (GitHub URL + Local .py path / File picker)
    let mut add_card = card(t)
        .gap(10.0)
        .child(section_label(t, "ADD A PYTHON PLUGIN"))
        .child(
            text("One Python (.py) file (≤ 32 KB) with an OpenWhisper API 1 header. New plugins stay off until you inspect and trust their code.")
                .font(font(12.0, 420.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "plug-gh-url",
                        "https://github.com/owner/plugin",
                        &s.set_deep.plugin_github_url,
                        |s| &mut s.set_deep.plugin_github_url,
                    )
                    .grow(1.0),
                )
                .child(
                    pill_button(
                        t,
                        "plug-add-gh",
                        if s.set_deep.plugin_busy {
                            "Adding…"
                        } else {
                            "Add from GitHub"
                        },
                        Some(&icons::DOWNLOAD),
                        true,
                    )
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        let url = s.set_deep.plugin_github_url.text.trim().to_string();
                        if url.is_empty() {
                            s.toast("Enter a GitHub plugin URL", ToastTone::Warning, tx);
                            return;
                        }
                        if let Some(b) = s.backend.clone() {
                            s.set_deep.plugin_busy = true;
                            b.add_plugin_from_github(url);
                        }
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
                        "plug-local-path",
                        "Local .py file path…",
                        &s.set_deep.plugin_local_path,
                        |s| &mut s.set_deep.plugin_local_path,
                    )
                    .grow(1.0),
                )
                .child(
                    pill_button(
                        t,
                        "plug-browse-py",
                        "Browse .py…",
                        Some(&icons::FOLDER),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.pick_action_program(ProgramPickTarget::PluginLocalFile);
                        }
                    }),
                )
                .child(
                    pill_button(t, "plug-add-local", "Install File", Some(&icons::PLUS), false)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            let path = s.set_deep.plugin_local_path.text.trim().to_string();
                            if path.is_empty() {
                                s.toast("Enter or browse a local .py file path", ToastTone::Warning, tx);
                                return;
                            }
                            if let Some(b) = s.backend.clone() {
                                s.set_deep.plugin_busy = true;
                                b.add_plugin_from_file(path);
                            }
                        }),
                ),
        );

    if let Some(err) = &s.set_deep.plugin_error {
        add_card = add_card.child(
            text(err.clone())
                .font(font(12.0, 500.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }
    out = out.child(add_card);

    // Installed Plugins List
    let mut inst_card = card(t).gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "INSTALLED PLUGINS"))
            .child(
                row()
                    .gap(6.0)
                    .child(
                        pill_button(t, "plug-refresh", "Refresh", Some(&icons::REFRESH), false)
                            .on_press(|s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.get_plugins();
                                }
                            }),
                    )
                    .child(if any_enabled {
                        danger_button(t, "plug-disable-all", "Turn All Off", None).on_press(
                            |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.disable_plugins();
                                }
                            },
                        )
                    } else {
                        el()
                    }),
            ),
    );

    if plugins.is_empty() {
        inst_card = inst_card.child(empty_state(
            t,
            &icons::PLUG,
            "No plugins installed",
            "Add a plugin from GitHub or a local .py file above to review its code and options.",
        ));
    } else {
        for inst in plugins {
            let p = &inst.plugin;
            let last_run = inst.runs.first();
            let det_plugin = p.clone();
            let tog_id = p.id.clone();
            let tog_digest = p.digest.clone();
            let tog_name = p.name.clone();
            let cur_en = p.enabled;

            inst_card = inst_card.child(
                row()
                    .key(format!("plug-row-{}", p.id))
                    .w_full()
                    .padding(11.0)
                    .gap(10.0)
                    .center_y()
                    .justify_between()
                    .radius(10.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(3.0)
                            .child(
                                row()
                                    .gap(6.0)
                                    .center_y()
                                    .child(
                                        text(p.name.clone()).font(font(13.5, 620.0)).color(t.text),
                                    )
                                    .child(badge(format!("v{}", p.version), t.muted, t.surface))
                                    .child(if let Some(r) = last_run {
                                        badge(
                                            format!("{} ({} ms)", r.result, r.elapsed_ms),
                                            if r.ok { t.green_text } else { t.red_text },
                                            if r.ok { t.green_wash } else { t.red_wash },
                                        )
                                    } else {
                                        el()
                                    }),
                            )
                            .child(
                                text(p.description.clone())
                                    .font(font(12.0, 420.0))
                                    .color(t.muted)
                                    .truncate()
                                    .w_full(),
                            ),
                    )
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(
                                pill_button(
                                    t,
                                    format!("plug-det-{}", p.id),
                                    "Details",
                                    Some(&icons::FILE_TEXT),
                                    false,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        s.set_deep.plugin_option_drafts =
                                            plugin_option_drafts(&det_plugin);
                                        s.set_deep.plugin_details_id = Some(det_plugin.id.clone());
                                    },
                                ),
                            )
                            .child(switch(
                                t,
                                format!("plug-en-{}", p.id),
                                format!("Enable {}", p.name),
                                p.enabled,
                                move |s, _| {
                                    if cur_en {
                                        if let Some(b) = s.backend.clone() {
                                            b.change_plugin(
                                                tog_id.clone(),
                                                tog_digest.clone(),
                                                PluginChange::TurnOff,
                                            );
                                        }
                                    } else {
                                        s.set_deep.plugin_trust_confirm = Some((
                                            tog_id.clone(),
                                            tog_digest.clone(),
                                            tog_name.clone(),
                                        ));
                                    }
                                },
                            )),
                    ),
            );
        }
    }

    out.child(inst_card)
}

const MCP_CORE_PERMS: &[(&str, &str, &str)] = &[
    (
        "mcp_retitle_transcriptions",
        "Rename dictations",
        "Keep the original transcript text and audio intact.",
    ),
    (
        "mcp_retitle_meetings",
        "Rename finished meetings",
        "Change titles of local saved meetings.",
    ),
    (
        "mcp_manage_annotations",
        "Attach agent notes & tags",
        "Let assistants attach metadata annotations and tags to saved records.",
    ),
    (
        "api_manage_personalization",
        "Manage personalization",
        "Change dictionary words, snippets, app styles, languages and Start profile.",
    ),
    (
        "api_manage_cleanup_rules",
        "Manage learned cleanup rules",
        "Add, change and remove rules that shape cleaned text.",
    ),
    (
        "api_live_events",
        "Read live events",
        "See recording state and new dictations as they happen.",
    ),
    (
        "mcp_events_enabled",
        "Push events",
        "Send live events to addresses an assistant subscribes with.",
    ),
    (
        "api_control_recording",
        "Start and stop dictation",
        "Record with your microphone.",
    ),
    (
        "api_control_meetings",
        "Control Meeting Mode",
        "Start, edit and end meetings.",
    ),
    (
        "api_meeting_intelligence",
        "Act as Meeting Intelligence",
        "Write cards, notes and reports as the meeting's agent.",
    ),
    (
        "api_read_walkthroughs",
        "Read walkthroughs",
        "Read saved walkthroughs and their screenshots.",
    ),
    (
        "api_control_walkthroughs",
        "Control walkthroughs",
        "Record walkthroughs and take screenshots.",
    ),
    (
        "api_run_actions",
        "Run actions and transforms",
        "Run saved actions (deliveries still ask to confirm).",
    ),
    (
        "api_agent_prompts",
        "Send words to coding agents",
        "Let actions pass an assistant's words to coding agents.",
    ),
    (
        "api_text_filters",
        "Change dictated text",
        "Let programs filter dictated words before pasting.",
    ),
    (
        "api_control_app",
        "Control the app",
        "Choose models/mics, transcribe files and move windows.",
    ),
];

fn mcp_tab_view(s: &AppState, t: &Theme, wide: bool) -> El {
    let mcp_running = s
        .server_statuses
        .as_ref()
        .is_some_and(|st| st.mcp_server.running);
    let api_running = s
        .server_statuses
        .as_ref()
        .is_some_and(|st| st.history_api.running);
    let mcp_port = if s.settings.mcp_port == 0 {
        8767
    } else {
        s.settings.mcp_port
    };
    let mcp_url = s
        .server_statuses
        .as_ref()
        .filter(|st| st.mcp_server.running)
        .map(|st| format!("{}/mcp", st.mcp_server.url.trim_end_matches('/')))
        .unwrap_or_else(|| format!("http://127.0.0.1:{mcp_port}/mcp"));
    let api_url = s
        .server_statuses
        .as_ref()
        .map(|st| st.history_api.url.clone())
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:8766".to_string());

    let selected_fmt = s.set_deep.mcp_format;
    let preview_text = if !s.set_deep.mcp_preview_text.is_empty() {
        s.set_deep.mcp_preview_text.clone()
    } else {
        selected_fmt.setup_kind().preview(&mcp_url, "this-computer")
    };

    // 1. Top MCP Status Bar
    let status_bar = row()
        .w_full()
        .padding(14.0)
        .radius(13.0)
        .fill(if mcp_running { t.green_wash } else { t.surface })
        .border(
            1.0,
            if mcp_running {
                t.green.alpha(0.5)
            } else {
                t.border
            },
        )
        .center_y()
        .justify_between()
        .gap(12.0)
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(10.0)
                .center_y()
                .child(
                    el().size(10.0, 10.0)
                        .radius(5.0)
                        .fill(if mcp_running { t.green } else { t.off }),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(if mcp_running {
                                "Local MCP Server Running"
                            } else {
                                "Local MCP Server Stopped"
                            })
                            .font(font(13.5, 640.0))
                            .color(t.text),
                        )
                        .child(
                            text(if mcp_running {
                                format!("{mcp_url} · Loopback only while OpenWhisper is open.")
                            } else {
                                "Start a local MCP session to connect Claude Desktop, Cursor, Windsurf, or Claude Code.".to_string()
                            })
                            .font(font(12.0, 420.0))
                            .color(t.muted)
                            .truncate()
                            .w_full(),
                        ),
                ),
        )
        .child(switch(
            t,
            "mcp-main-sw",
            "Toggle Local MCP Server",
            mcp_running,
            move |s, _| {
                if mcp_running {
                    if let Some(b) = s.backend.clone() {
                        b.set_server_enabled("mcp_server".into(), false);
                    }
                } else {
                    s.set_deep.mcp_confirm_start_open = true;
                }
            },
        ));

    // 1.5 Active MCP Connections & Event Subscriptions (`mcp_connections` / `clear_mcp_subscriptions`)
    let conn_info = s.set_deep.mcp_connections.as_ref();
    let mcp_conn_bar = row()
        .key("mcp-connections-bar")
        .w_full()
        .padding(11.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .radius(11.0)
        .fill(t.surface)
        .border(1.0, t.border)
        .child(
            row()
                .gap(6.0)
                .center_y()
                .flex_wrap()
                .child(section_label(t, "CONNECTED CLIENTS"))
                .child(badge(
                    format!("{} program(s)", conn_info.map_or(0, |c| c.programs)),
                    t.muted,
                    t.field,
                ))
                .child(badge(
                    format!("{} channel(s)", conn_info.map_or(0, |c| c.channels)),
                    t.accent_soft,
                    t.tint,
                ))
                .child(badge(
                    format!(
                        "{} subscription(s)",
                        conn_info.map_or(0, |c| c.subscriptions)
                    ),
                    t.purple_text,
                    t.purple_wash,
                )),
        )
        .child(
            row()
                .gap(6.0)
                .child(
                    pill_button(
                        t,
                        "mcp-conn-refresh",
                        "Refresh",
                        Some(&icons::REFRESH),
                        false,
                    )
                    .h(26.0)
                    .px(8.0)
                    .on_press(|s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.refresh_mcp_connections();
                        }
                    }),
                )
                .child(
                    pill_button(
                        t,
                        "mcp-conn-clear-subs",
                        "Clear Subscriptions",
                        Some(&icons::TRASH),
                        false,
                    )
                    .h(26.0)
                    .px(8.0)
                    .on_press(|s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.clear_mcp_subscriptions();
                        }
                    }),
                ),
        );

    // 2. Connection & Setup Preview Card
    let mut fmt_row = row().w_full().gap(6.0);
    for fmt in McpClientFormat::ALL {
        let on = selected_fmt == fmt;
        fmt_row = fmt_row.child(
            pill_button(
                t,
                format!("mcp-fmt-{}", fmt.short_label()),
                fmt.short_label(),
                None,
                on,
            )
            .grow(1.0)
            .on_press(move |s: &mut AppState| {
                s.set_deep.mcp_format = fmt;
                if let Some(b) = s.backend.clone() {
                    b.preview_mcp_setup(fmt.setup_kind());
                } else {
                    let u = format!("http://127.0.0.1:{}/mcp", s.settings.mcp_port.max(8767));
                    s.set_deep.mcp_preview_text = fmt.setup_kind().preview(&u, "this-computer");
                }
            }),
        );
    }

    let copy_url_val = mcp_url.clone();
    let copy_setup_url = mcp_url.clone();
    let copy_token_url = mcp_url.clone();
    let mut conn_card = card(t)
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .child(section_label(t, "CLIENT SETUP PREVIEW & COPY"))
        .child(
            row()
                .w_full()
                .padding(9.0)
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(
                    text(mcp_url.clone())
                        .font(font(12.0, 560.0))
                        .color(t.text)
                        .selectable(true)
                        .truncate()
                        .grow(1.0),
                )
                .child(
                    pill_button(t, "mcp-copy-url", "Copy URL", Some(&icons::COPY), false).on_press(
                        move |s: &mut AppState, tx: &mut Tx| {
                            s.copy_text("mcp-url", copy_url_val.clone(), tx);
                        },
                    ),
                ),
        )
        .child(fmt_row)
        .child(
            text(format!("Target: {}", selected_fmt.label()))
                .font(font(11.5, 500.0))
                .color(t.muted),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    pill_button(
                        t,
                        "mcp-copy-setup",
                        selected_fmt.copy_label(),
                        Some(&icons::COPY),
                        true,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if let Some(b) = s.backend.clone() {
                            s.set_deep.mcp_busy = true;
                            b.copy_mcp_setup(selected_fmt.setup_kind(), copy_setup_url.clone());
                        } else {
                            let sample = selected_fmt
                                .setup_kind()
                                .preview(&copy_setup_url, "this-computer");
                            s.copy_text("mcp-setup", sample, tx);
                        }
                    }),
                )
                .child(
                    pill_button(t, "mcp-copy-tok", "Copy Token", Some(&icons::KEY), false)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if let Some(b) = s.backend.clone() {
                                s.set_deep.mcp_busy = true;
                                b.copy_mcp_setup(McpSetupKind::Token, copy_token_url.clone());
                            } else {
                                s.toast(
                                    "Start local MCP server to copy bearer token",
                                    ToastTone::Info,
                                    tx,
                                );
                            }
                        }),
                )
                .child(el().grow(1.0))
                .child(
                    pill_button(
                        t,
                        "mcp-toggle-prev",
                        if s.set_deep.mcp_preview_open {
                            "Hide Preview"
                        } else {
                            "Show Preview"
                        },
                        None,
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        s.set_deep.mcp_preview_open = !s.set_deep.mcp_preview_open;
                    }),
                ),
        );

    if s.set_deep.mcp_preview_open {
        conn_card = conn_card.child(
            col()
                .w_full()
                .padding(11.0)
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    text(preview_text)
                        .font(font(11.5, 440.0).lh(17.0))
                        .color(t.body)
                        .wrap()
                        .w_full()
                        .selectable(true),
                ),
        );
    }

    // Advanced port settings
    conn_card = conn_card.child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(
                pill_button(
                    t,
                    "mcp-adv-toggle",
                    if s.set_deep.mcp_advanced_open {
                        "Hide Advanced Port"
                    } else {
                        "Advanced Loopback Port"
                    },
                    None,
                    false,
                )
                .on_press(|s: &mut AppState| {
                    s.set_deep.mcp_advanced_open = !s.set_deep.mcp_advanced_open;
                }),
            )
            .child(badge(format!("Port :{mcp_port}"), t.muted, t.field)),
    );
    if s.set_deep.mcp_advanced_open {
        conn_card = conn_card.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    single_line_input(t, "mcp-port-in", "8767", &s.set_deep.mcp_port_input, |s| {
                        &mut s.set_deep.mcp_port_input
                    })
                    .w(120.0),
                )
                .child(
                    pill_button(t, "mcp-port-save", "Save Port", Some(&icons::CHECK), false)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            if let Ok(port) = s.set_deep.mcp_port_input.text.trim().parse::<u16>()
                                && port > 0
                            {
                                s.dispatch_patch_settings(UiAppSettingsPatch {
                                    mcp_port: Some(port),
                                    ..Default::default()
                                });
                                s.toast(format!("MCP port set to {port}"), ToastTone::Success, tx);
                            } else {
                                s.toast("Enter a port between 1 and 65535", ToastTone::Warning, tx);
                            }
                        }),
                )
                .child(
                    text(if mcp_running {
                        "Stop MCP server first to apply port change."
                    } else {
                        "Bound to 127.0.0.1 only."
                    })
                    .font(font(11.5, 420.0))
                    .color(t.muted),
                ),
        );
    }

    // 3. Permissions Card
    let write_tools = s.settings.mcp_allow_write_tools;
    let mut perms_card = card(t)
        .grow(1.0)
        .min_w(0.0)
        .gap(6.0)
        .child(section_label(t, "MCP & API PERMISSIONS"))
        .child(
            row()
                .w_full()
                .py(4.0)
                .center_y()
                .justify_between()
                .child(
                    text("Read saved transcripts & search")
                        .font(font(12.5, 560.0))
                        .color(t.text),
                )
                .child(badge("Included", t.green_text, t.green_wash)),
        )
        .child(divider(t))
        .child(
            row()
                .w_full()
                .py(4.0)
                .center_y()
                .justify_between()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text("Allow preference writes over MCP")
                                .font(font(12.5, 560.0))
                                .color(t.text),
                        )
                        .child(
                            text("Change theme, auto-paste, and cleanup settings.")
                                .font(font(11.0, 420.0))
                                .color(t.muted),
                        ),
                )
                .child(switch(
                    t,
                    "mcp-perm-writes",
                    "Allow preference writes",
                    write_tools,
                    move |s, _| {
                        s.dispatch_patch_settings(UiAppSettingsPatch {
                            mcp_allow_write_tools: Some(!write_tools),
                            ..Default::default()
                        });
                    },
                )),
        );

    for &(core_key, label, detail) in MCP_CORE_PERMS {
        let on = s.set_deep.core_bool(core_key, false);
        perms_card = perms_card.child(divider(t)).child(
            row()
                .key(format!("mcp-perm-{core_key}"))
                .w_full()
                .py(4.0)
                .center_y()
                .justify_between()
                .gap(10.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(text(label).font(font(12.5, 540.0)).color(t.text))
                        .child(
                            text(detail)
                                .font(font(11.0, 420.0))
                                .color(t.muted)
                                .wrap()
                                .w_full(),
                        ),
                )
                .child(switch(
                    t,
                    format!("sw-{core_key}"),
                    label,
                    on,
                    move |s, _| {
                        if let Some(b) = s.backend.clone() {
                            b.patch_core_bool(core_key, !on);
                        } else {
                            s.set_deep
                                .core
                                .insert(core_key.into(), serde_json::Value::Bool(!on));
                        }
                    },
                )),
        );
    }

    // 4. Local History HTTP/SSE API Card
    let api_copy = api_url.clone();
    let api_card = card(t).gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .gap(10.0)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(
                                text("History HTTP / SSE Background API")
                                    .font(font(13.5, 620.0))
                                    .color(t.text),
                            )
                            .child(badge(
                                if api_running { "Running" } else { "Stopped" },
                                if api_running { t.green_text } else { t.muted },
                                if api_running { t.green_wash } else { t.field },
                            )),
                    )
                    .child(
                        text(format!(
                            "{api_url} · Stream live dictation events and query history locally."
                        ))
                        .font(font(11.5, 420.0))
                        .color(t.muted),
                    ),
            )
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(
                        pill_button(t, "api-copy-url", "Copy URL", Some(&icons::COPY), false)
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                s.copy_text("api-url", api_copy.clone(), tx);
                            }),
                    )
                    .child(switch(
                        t,
                        "api-srv-sw",
                        "Toggle History API",
                        api_running,
                        move |s, _| {
                            if let Some(b) = s.backend.clone() {
                                b.set_server_enabled("history_api".into(), !api_running);
                            }
                        },
                    )),
            ),
    );

    let main_grid = if wide {
        row().w_full().gap(12.0).child(conn_card).child(perms_card)
    } else {
        col().w_full().gap(12.0).child(conn_card).child(perms_card)
    };

    col()
        .w_full()
        .gap(12.0)
        .child(status_bar)
        .child(mcp_conn_bar)
        .child(main_grid)
        .child(api_card)
}

// =============================================================================
// 3. Text Transforms CRUD Panel (mounted inside Personalize)
// =============================================================================

#[must_use]
pub fn transforms_panel(s: &AppState, t: &Theme) -> El {
    let insert_no_sel = s
        .set_deep
        .core_bool("command_mode_insert_without_selection", false);
    let editing = s.set_deep.transform_editing_id.is_some();

    let mut list_card = card(t).gap(10.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "SAVED TEXT TRANSFORMS"))
            .child(badge(
                format!("{} / 50", s.set_deep.transforms.len()),
                t.muted,
                t.field,
            )),
    );

    // Add / Edit form
    list_card = list_card
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "tr-name-in",
                        "Transform name (e.g. Make formal)…",
                        &s.set_deep.transform_name_input,
                        |s| &mut s.set_deep.transform_name_input,
                    )
                    .grow(1.0),
                )
                .child(
                    single_line_input(
                        t,
                        "tr-hk-in",
                        "Shortcut (optional, e.g. Ctrl+Alt+P)",
                        &s.set_deep.transform_hotkey_input,
                        |s| &mut s.set_deep.transform_hotkey_input,
                    )
                    .w(210.0),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "tr-inst-in",
                        "Rewrite instruction applied to selected text…",
                        &s.set_deep.transform_inst_input,
                        |s| &mut s.set_deep.transform_inst_input,
                    )
                    .grow(1.0),
                )
                .child(if editing {
                    pill_button(t, "tr-cancel-ed", "Cancel", None, false).on_press(
                        |s: &mut AppState| {
                            s.set_deep.transform_editing_id = None;
                            s.set_deep.transform_name_input = TextEdit::new("");
                            s.set_deep.transform_inst_input = TextEdit::new("");
                            s.set_deep.transform_hotkey_input = TextEdit::new("");
                        },
                    )
                } else {
                    el()
                })
                .child(
                    pill_button(
                        t,
                        "tr-save-btn",
                        if editing { "Save" } else { "Add Transform" },
                        Some(if editing { &icons::SAVE } else { &icons::PLUS }),
                        true,
                    )
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        let name = s.set_deep.transform_name_input.text.trim().to_string();
                        let instruction = s.set_deep.transform_inst_input.text.trim().to_string();
                        let hotkey = s.set_deep.transform_hotkey_input.text.trim().to_string();
                        if name.is_empty() || instruction.is_empty() {
                            s.toast(
                                "Enter both a transform name and rewrite instruction",
                                ToastTone::Warning,
                                tx,
                            );
                            return;
                        }
                        let id = s
                            .set_deep
                            .transform_editing_id
                            .clone()
                            .unwrap_or_else(ow_automation::actions::new_action_id);
                        let tr = TextTransform {
                            id,
                            name,
                            instruction,
                            hotkey,
                        };
                        if let Some(b) = s.backend.clone() {
                            b.save_transform(tr);
                        } else {
                            s.set_deep.transforms.retain(|t| t.id != tr.id);
                            s.set_deep.transforms.push(tr);
                            s.set_deep.transform_editing_id = None;
                            s.set_deep.transform_name_input = TextEdit::new("");
                            s.set_deep.transform_inst_input = TextEdit::new("");
                            s.set_deep.transform_hotkey_input = TextEdit::new("");
                            s.toast("Text transform saved", ToastTone::Success, tx);
                        }
                    }),
                ),
        )
        .child(divider(t));

    if s.set_deep.transforms.is_empty() {
        list_card = list_card.child(empty_state(
            t,
            &icons::WAND_SPARKLES,
            "No saved transforms yet",
            "Create reusable rewrite instructions with optional global shortcuts.",
        ));
    } else {
        for tr in &s.set_deep.transforms {
            let edit_tr = tr.clone();
            let del_id = tr.id.clone();
            let bind_id = tr.id.clone();
            let bind_name = tr.name.clone();
            let bind_hk = tr.hotkey.clone();

            list_card = list_card.child(
                row()
                    .key(format!("tr-row-{}", tr.id))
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
                                        text(tr.name.clone()).font(font(13.0, 620.0)).color(t.text),
                                    )
                                    .child(if !tr.hotkey.is_empty() {
                                        badge(tr.hotkey.clone(), t.accent_soft, t.tint)
                                    } else {
                                        el()
                                    }),
                            )
                            .child(
                                text(tr.instruction.clone())
                                    .font(font(11.5, 420.0))
                                    .color(t.muted)
                                    .truncate()
                                    .w_full(),
                            ),
                    )
                    .child(
                        row()
                            .gap(4.0)
                            .center_y()
                            .child(
                                icon_button(
                                    t,
                                    format!("tr-hk-{}", tr.id),
                                    "Bind shortcut",
                                    &icons::KEYBOARD,
                                    t.muted,
                                    26.0,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        if let Some(b) = s.backend.clone() {
                                            b.set_hotkey_capture(true);
                                        }
                                        s.set_deep.binding_hotkey_modal =
                                            Some(BindingHotkeyModalState {
                                                kind: ConflictKind::Transform,
                                                id: bind_id.clone(),
                                                label: format!("Transform: {bind_name}"),
                                                input: TextEdit::new(&bind_hk),
                                                error: None,
                                                saving: false,
                                            });
                                    },
                                ),
                            )
                            .child(
                                icon_button(
                                    t,
                                    format!("tr-ed-{}", tr.id),
                                    "Edit transform",
                                    &icons::EDIT,
                                    t.muted,
                                    26.0,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        s.set_deep.transform_editing_id = Some(edit_tr.id.clone());
                                        s.set_deep.transform_name_input =
                                            TextEdit::new(&edit_tr.name);
                                        s.set_deep.transform_inst_input =
                                            TextEdit::new(&edit_tr.instruction);
                                        s.set_deep.transform_hotkey_input =
                                            TextEdit::new(&edit_tr.hotkey);
                                    },
                                ),
                            )
                            .child(
                                icon_button(
                                    t,
                                    format!("tr-del-{}", tr.id),
                                    "Delete transform",
                                    &icons::TRASH,
                                    t.red_text,
                                    26.0,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        if let Some(b) = s.backend.clone() {
                                            b.delete_transform(del_id.clone());
                                        } else {
                                            s.set_deep.transforms.retain(|t| t.id != del_id);
                                        }
                                    },
                                ),
                            ),
                    ),
            );
        }
    }

    col()
        .w_full()
        .gap(12.0)
        .child(
            card(t).gap(6.0).child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .gap(12.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                text("Write new text when nothing is selected (Command Mode)")
                                    .font(font(13.0, 560.0))
                                    .color(t.text),
                            )
                            .child(
                                text("If no text is highlighted, Command Mode drafts fresh text straight at your cursor.")
                                    .font(font(12.0, 420.0))
                                    .color(t.muted),
                            ),
                    )
                    .child(switch(
                        t,
                        "tr-cmd-nosel",
                        "Write new text when nothing selected",
                        insert_no_sel,
                        move |s, _| {
                            if let Some(b) = s.backend.clone() {
                                b.patch_core_bool(
                                    "command_mode_insert_without_selection",
                                    !insert_no_sel,
                                );
                            } else {
                                s.set_deep.core.insert(
                                    "command_mode_insert_without_selection".into(),
                                    serde_json::Value::Bool(!insert_no_sel),
                                );
                            }
                        },
                    )),
            ),
        )
        .child(list_card)
}

// =============================================================================
// 4. Storage, Save Folders, Backups, Restore, Import & Reset Deep View
// =============================================================================

#[must_use]
pub fn storage_backups_deep_page(s: &AppState, t: &Theme, wide: bool) -> El {
    col()
        .w_full()
        .gap(12.0)
        .child(save_folders_card(s, t))
        .child(create_backup_card(s, t))
        .child(backup_schedule_card(s, t, wide))
        .child(inspect_restore_card(s, t))
        .child(profile_import_card(s, t))
        .child(logs_and_reset_card(t))
}

fn save_folders_card(s: &AppState, t: &Theme) -> El {
    let folders_state = s.save_folders.as_ref();
    let main_path = folders_state
        .map(|st| {
            if st.main.is_empty() {
                st.data_root.clone()
            } else {
                st.main.clone()
            }
        })
        .unwrap_or_else(|| "Default OpenWhisper data folder".to_string());
    let main_custom = folders_state.is_some_and(|st| !st.main.is_empty());

    let mut c = card(t)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(section_label(t, "SAVE FOLDERS"))
                .child(
                    pill_button(t, "sf-refresh", "Refresh", Some(&icons::REFRESH), false).on_press(
                        |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.refresh_save_folders();
                            }
                        },
                    ),
                ),
        )
        .child(
            row()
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
                                    text("Main Save Folder")
                                        .font(font(13.0, 600.0))
                                        .color(t.text),
                                )
                                .child(if main_custom {
                                    badge("Custom", t.accent_soft, t.tint)
                                } else {
                                    badge("Default", t.muted, t.surface)
                                }),
                        )
                        .child(
                            text(main_path)
                                .font(font(11.5, 420.0))
                                .color(t.muted)
                                .truncate()
                                .w_full(),
                        ),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(if main_custom {
                            pill_button(t, "sf-main-def", "Use Default", None, false).on_press(
                                |s: &mut AppState| {
                                    s.set_deep.pending_folder_change = Some(PendingFolderChange {
                                        kind: "main".to_string(),
                                        label: "Main Save Folder".to_string(),
                                        path: String::new(),
                                    });
                                },
                            )
                        } else {
                            el()
                        })
                        .child(
                            pill_button(t, "sf-main-pick", "Change…", Some(&icons::FOLDER), false)
                                .on_press(|s: &mut AppState| {
                                    if let Some(b) = s.backend.clone() {
                                        b.pick_folder(FolderPickTarget::SaveFolder {
                                            kind: "main".to_string(),
                                            label: "Main Save Folder".to_string(),
                                        });
                                    }
                                }),
                        ),
                ),
        );

    for (kind, label) in [
        ("recordings", "Dictation Recordings"),
        ("meetings", "Meeting Recordings"),
        ("captures", "Walkthroughs & Screenshots"),
    ] {
        let info = folders_state.and_then(|st| st.folders.iter().find(|f| f.kind == kind));
        let path_str = info
            .map(|f| f.path.clone())
            .unwrap_or_else(|| format!("Default {kind} folder"));
        let is_custom = info.is_some_and(|f| f.source == "custom");
        let stats_lbl = info
            .map(|f| format!("{} items · {}", f.items, fmt_bytes(f.bytes)))
            .unwrap_or_default();

        c = c.child(
            row()
                .key(format!("sf-row-{kind}"))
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
                                .child(text(label).font(font(12.5, 600.0)).color(t.text))
                                .child(if is_custom {
                                    badge("Custom", t.accent_soft, t.tint)
                                } else {
                                    el()
                                })
                                .child(if !stats_lbl.is_empty() {
                                    text(stats_lbl).font(font(11.0, 440.0)).color(t.faint)
                                } else {
                                    el()
                                }),
                        )
                        .child(
                            text(path_str)
                                .font(font(11.5, 420.0))
                                .color(t.muted)
                                .truncate()
                                .w_full(),
                        ),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(if is_custom {
                            pill_button(t, format!("sf-def-{kind}"), "Default", None, false)
                                .on_press(move |s: &mut AppState| {
                                    s.set_deep.pending_folder_change = Some(PendingFolderChange {
                                        kind: kind.to_string(),
                                        label: label.to_string(),
                                        path: String::new(),
                                    });
                                })
                        } else {
                            el()
                        })
                        .child(
                            pill_button(
                                t,
                                format!("sf-pick-{kind}"),
                                "Change…",
                                Some(&icons::FOLDER),
                                false,
                            )
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.pick_folder(FolderPickTarget::SaveFolder {
                                        kind: kind.to_string(),
                                        label: label.to_string(),
                                    });
                                }
                            }),
                        ),
                ),
        );
    }

    c
}

fn create_backup_card(s: &AppState, t: &Theme) -> El {
    let inc_rec = s.set_deep.backup_include_recordings;
    let inc_aud = s.set_deep.backup_include_audio;
    let latest = s
        .backup_status
        .as_ref()
        .and_then(|b| b.last_backup.as_ref());

    let mut c = card(t)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(section_label(t, "CREATE BACKUP ARCHIVE"))
                .child(badge(
                    format!("{} MB used", s.stats.storage_used_mb),
                    t.accent_soft,
                    t.tint,
                )),
        )
        .child(
            text(if let Some(info) = latest {
                format!(
                    "Last backup: {} ({}) · {}",
                    info.created_at,
                    fmt_bytes(info.size_bytes),
                    info.file_name
                )
            } else {
                "No backup archive created yet.".to_string()
            })
            .font(font(12.0, 500.0))
            .color(t.body)
            .wrap()
            .w_full(),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("Include saved recordings & captures")
                        .font(font(12.5, 520.0))
                        .color(t.text),
                )
                .child(switch(
                    t,
                    "bk-inc-rec",
                    "Include recordings",
                    inc_rec,
                    move |s, _| {
                        s.set_deep.backup_include_recordings = !inc_rec;
                    },
                )),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("Include audio WAV files")
                        .font(font(12.5, 520.0))
                        .color(t.text),
                )
                .child(switch(
                    t,
                    "bk-inc-aud",
                    "Include audio",
                    inc_aud,
                    move |s, _| {
                        s.set_deep.backup_include_audio = !inc_aud;
                    },
                )),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "bk-dest-in",
                        "Optional output path (leave blank for default backups folder)…",
                        &s.set_deep.backup_custom_dest,
                        |s| &mut s.set_deep.backup_custom_dest,
                    )
                    .grow(1.0),
                )
                .child(
                    pill_button(t, "bk-dest-pick", "Folder…", Some(&icons::FOLDER), false)
                        .on_press(|s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.pick_folder(FolderPickTarget::BackupManualDestination);
                            }
                        }),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    pill_button(
                        t,
                        "bk-create-now",
                        if s.set_deep.backup_busy {
                            "Creating…"
                        } else {
                            "Create Backup Now"
                        },
                        Some(&icons::SAVE),
                        true,
                    )
                    .on_press(|s: &mut AppState| {
                        let dest = s.set_deep.backup_custom_dest.text.trim().to_string();
                        let inc_r = s.set_deep.backup_include_recordings;
                        let inc_a = s.set_deep.backup_include_audio;
                        if let Some(b) = s.backend.clone() {
                            s.set_deep.backup_busy = true;
                            b.create_backup(
                                (!dest.is_empty()).then_some(dest),
                                Some(inc_r),
                                Some(inc_a),
                            );
                        }
                    }),
                )
                .child(
                    pill_button(
                        t,
                        "bk-save-as",
                        "Save Backup As…",
                        Some(&icons::DOWNLOAD),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        let inc =
                            s.set_deep.backup_include_recordings || s.set_deep.backup_include_audio;
                        if let Some(b) = s.backend.clone() {
                            s.set_deep.backup_busy = true;
                            b.save_backup_archive_dialog(inc);
                        }
                    }),
                )
                .child(
                    pill_button(
                        t,
                        "bk-open-data",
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
        );

    c = c.child(
        text("Speech models, OS keyring API keys, and paired device credentials are excluded. Backup archives are not encrypted.")
            .font(font(11.5, 420.0))
            .color(t.faint)
            .wrap()
            .w_full(),
    );
    c
}

fn backup_schedule_card(s: &AppState, t: &Theme, wide: bool) -> El {
    let freq = s
        .backup_status
        .as_ref()
        .map_or(BackupFrequency::Off, |b| b.frequency);
    let dest_str = s
        .backup_status
        .as_ref()
        .map(|b| b.destination.display().to_string())
        .unwrap_or_default();
    let next_at = s.backup_status.as_ref().and_then(|b| b.next_backup_at);
    let last_err = s.set_deep.backup_schedule_error.as_deref().or_else(|| {
        s.backup_status
            .as_ref()
            .map(|b| b.last_error.as_str())
            .filter(|e| !e.is_empty())
    });

    let mut freq_row = row().w_full().gap(6.0);
    for (val, lbl) in [
        (BackupFrequency::Off, "Off"),
        (BackupFrequency::Daily, "Daily"),
        (BackupFrequency::Weekly, "Weekly"),
    ] {
        let on = freq == val;
        freq_row = freq_row.child(
            pill_button(t, format!("bk-freq-{lbl}"), lbl, None, on)
                .grow(1.0)
                .on_press(move |s: &mut AppState| {
                    let retention = s
                        .set_deep
                        .backup_retention_input
                        .text
                        .trim()
                        .parse::<usize>()
                        .unwrap_or(7)
                        .clamp(1, 100);
                    let cur_dest = s
                        .backup_status
                        .as_ref()
                        .map(|b| b.destination.display().to_string())
                        .unwrap_or_default();
                    if let Some(b) = s.backend.clone() {
                        if val != BackupFrequency::Off && cur_dest.trim().is_empty() {
                            b.pick_folder(FolderPickTarget::BackupDestination);
                        } else {
                            b.set_backup_schedule(val, retention, cur_dest);
                        }
                    }
                }),
        );
    }

    let mut controls = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .child(section_label(t, "AUTOMATIC SCHEDULE"))
        .child(freq_row)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    el().grow(1.0)
                        .min_w(0.0)
                        .px(10.0)
                        .h(34.0)
                        .center_y()
                        .radius(9.0)
                        .fill(t.field)
                        .border(1.0, t.border)
                        .child(
                            text(if dest_str.is_empty() {
                                "Choose automatic backup folder…".to_string()
                            } else {
                                dest_str.clone()
                            })
                            .font(font(12.0, 460.0))
                            .color(if dest_str.is_empty() { t.faint } else { t.text })
                            .truncate()
                            .w_full(),
                        ),
                )
                .child(
                    pill_button(t, "bk-sched-pick", "Browse…", Some(&icons::FOLDER), false)
                        .on_press(|s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.pick_folder(FolderPickTarget::BackupDestination);
                            }
                        }),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text("Keep latest archives (1–100):")
                        .font(font(12.0, 500.0))
                        .color(t.muted),
                )
                .child(
                    single_line_input(
                        t,
                        "bk-ret-in",
                        "7",
                        &s.set_deep.backup_retention_input,
                        |s| &mut s.set_deep.backup_retention_input,
                    )
                    .w(72.0),
                )
                .child(
                    pill_button(t, "bk-sched-save", "Save", Some(&icons::CHECK), false).on_press(
                        move |s: &mut AppState, tx: &mut Tx| {
                            let Ok(count) = s
                                .set_deep
                                .backup_retention_input
                                .text
                                .trim()
                                .parse::<usize>()
                            else {
                                s.toast("Enter a number from 1 to 100", ToastTone::Warning, tx);
                                return;
                            };
                            if !(1..=100).contains(&count) {
                                s.toast("Keep between 1 and 100 backups", ToastTone::Warning, tx);
                                return;
                            }
                            let cur_dest = s
                                .backup_status
                                .as_ref()
                                .map(|b| b.destination.display().to_string())
                                .unwrap_or_default();
                            if let Some(b) = s.backend.clone() {
                                b.set_backup_schedule(freq, count, cur_dest);
                            }
                        },
                    ),
                ),
        );

    if let Some(ts) = next_at
        && let Some(dt) = Utc.timestamp_opt(ts, 0).single()
    {
        let local_dt: DateTime<Local> = dt.with_timezone(&Local);
        controls = controls.child(
            text(format!(
                "Next automatic backup: {}",
                local_dt.format("%Y-%m-%d %H:%M")
            ))
            .font(font(11.5, 500.0))
            .color(t.accent_soft),
        );
    }
    if let Some(err) = last_err {
        controls = controls.child(
            text(err.to_string())
                .font(font(11.5, 500.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    let cal = backup_calendar_widget(s, t, freq, next_at);

    card(t).gap(12.0).child(if wide {
        row().w_full().gap(16.0).child(controls).child(cal.w(290.0))
    } else {
        col().w_full().gap(12.0).child(controls).child(cal)
    })
}

fn backup_calendar_widget(
    s: &AppState,
    t: &Theme,
    freq: BackupFrequency,
    next_at: Option<i64>,
) -> El {
    let year = s.set_deep.backup_cal_year;
    let month = s.set_deep.backup_cal_month;
    let first = NaiveDate::from_ymd_opt(year, month, 1)
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(2026, 1, 1).expect("valid date"));
    let start_offset = first.weekday().num_days_from_monday() as i64;
    let start_date = first - chrono::Duration::days(start_offset);

    let latest_date: Option<NaiveDate> = s
        .backup_status
        .as_ref()
        .and_then(|b| b.last_backup.as_ref())
        .and_then(|info| info.created_at.get(..10))
        .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
    let next_date: Option<NaiveDate> = next_at
        .and_then(|ts| Utc.timestamp_opt(ts, 0).single())
        .map(|dt| dt.with_timezone(&Local).date_naive());

    let month_label = first.format("%B %Y").to_string();

    let mut head = row()
        .w_full()
        .center_y()
        .justify_between()
        .child(text(month_label).font(font(12.5, 620.0)).color(t.text))
        .child(
            row()
                .gap(4.0)
                .child(
                    icon_button(
                        t,
                        "bk-cal-prev",
                        "Previous month",
                        &icons::CHEVRON_LEFT,
                        t.muted,
                        24.0,
                    )
                    .on_press(|s: &mut AppState| {
                        if s.set_deep.backup_cal_month == 1 {
                            s.set_deep.backup_cal_year -= 1;
                            s.set_deep.backup_cal_month = 12;
                        } else {
                            s.set_deep.backup_cal_month -= 1;
                        }
                    }),
                )
                .child(
                    icon_button(
                        t,
                        "bk-cal-next",
                        "Next month",
                        &icons::CHEVRON_RIGHT,
                        t.muted,
                        24.0,
                    )
                    .on_press(|s: &mut AppState| {
                        if s.set_deep.backup_cal_month == 12 {
                            s.set_deep.backup_cal_year += 1;
                            s.set_deep.backup_cal_month = 1;
                        } else {
                            s.set_deep.backup_cal_month += 1;
                        }
                    }),
                ),
        );

    let mut wd_row = row().w_full().gap(3.0);
    for wd in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"] {
        wd_row = wd_row.child(
            el().grow(1.0)
                .center()
                .child(text(wd).font(font(10.0, 600.0)).color(t.faint)),
        );
    }

    let mut grid = col().w_full().gap(3.0);
    for wk in 0..6 {
        let mut r = row().key(format!("bk-cal-w-{wk}")).w_full().gap(3.0);
        for d in 0..7 {
            let day = start_date + chrono::Duration::days((wk * 7 + d) as i64);
            let in_month = day.month() == month;
            let is_latest = latest_date == Some(day);
            let is_planned = !is_latest
                && next_date.is_some_and(|nd| {
                    day >= nd
                        && match freq {
                            BackupFrequency::Daily => true,
                            BackupFrequency::Weekly => day.weekday() == nd.weekday(),
                            BackupFrequency::Off => false,
                        }
                });
            let bg = if is_latest {
                t.green_wash
            } else if is_planned {
                t.tint
            } else {
                t.field
            };
            let fg = if is_latest {
                t.green_text
            } else if is_planned {
                t.accent_soft
            } else if in_month {
                t.text
            } else {
                t.faint
            };
            r = r.child(
                el().key(format!("bk-cal-d-{wk}-{d}"))
                    .grow(1.0)
                    .h(24.0)
                    .center()
                    .radius(5.0)
                    .fill(bg)
                    .child(
                        text(format!("{}", day.day()))
                            .font(font(10.5, 560.0))
                            .color(fg),
                    ),
            );
        }
        grid = grid.child(r);
    }

    head = head.mb(2.0);
    col()
        .padding(10.0)
        .gap(5.0)
        .radius(10.0)
        .fill(t.sunken)
        .border(1.0, t.border)
        .child(head)
        .child(wd_row)
        .child(grid)
        .child(
            row()
                .gap(10.0)
                .center_y()
                .child(
                    row()
                        .gap(4.0)
                        .center_y()
                        .child(el().size(7.0, 7.0).radius(4.0).fill(t.green))
                        .child(text("Latest").font(font(10.5, 500.0)).color(t.muted)),
                )
                .child(
                    row()
                        .gap(4.0)
                        .center_y()
                        .child(el().size(7.0, 7.0).radius(4.0).fill(t.accent))
                        .child(text("Planned").font(font(10.5, 500.0)).color(t.muted)),
                ),
        )
}

fn inspect_restore_card(s: &AppState, t: &Theme) -> El {
    let mut c = card(t)
        .gap(10.0)
        .child(section_label(t, "INSPECT & STAGE RESTORE"))
        .child(
            text("Verify an .owbackup or legacy .fvbackup archive before staging a sanitized restore for next launch.")
                .font(font(12.0, 420.0))
                .color(t.muted),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "bk-rest-path",
                        "path/to/archive.owbackup or .fvbackup",
                        &s.set_deep.restore_path_input,
                        |s| &mut s.set_deep.restore_path_input,
                    )
                    .grow(1.0),
                )
                .child(
                    pill_button(t, "bk-rest-browse", "Browse…", Some(&icons::FOLDER), false)
                        .on_press(|s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.pick_action_program(ProgramPickTarget::BackupArchive);
                            }
                        }),
                )
                .child(
                    pill_button(t, "bk-inspect-btn", "Inspect", Some(&icons::SEARCH), false)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            let path = s.set_deep.restore_path_input.text.trim().to_string();
                            if path.is_empty() {
                                s.toast("Enter or browse a backup archive path", ToastTone::Warning, tx);
                                return;
                            }
                            if let Some(b) = s.backend.clone() {
                                b.inspect_backup(path);
                            }
                        }),
                ),
        );

    if let Some(info) = &s.set_deep.inspected_backup {
        let valid = info.checksum_valid;
        let mut box_el = col()
            .w_full()
            .padding(11.0)
            .gap(6.0)
            .radius(9.0)
            .fill(t.field)
            .border(1.0, t.border)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(
                                text(info.file_name.clone())
                                    .font(font(12.5, 620.0))
                                    .color(t.text),
                            )
                            .child(badge(format!(".{}", info.format), t.accent_soft, t.tint))
                            .child(badge(
                                if valid {
                                    "SHA-256 Valid"
                                } else {
                                    "Invalid Checksum"
                                },
                                if valid { t.green_text } else { t.red_text },
                                if valid { t.green_wash } else { t.red_wash },
                            )),
                    )
                    .child(
                        text(format!(
                            "{} · Schema v{}",
                            fmt_bytes(info.size_bytes),
                            info.schema_version
                        ))
                        .font(font(11.5, 450.0))
                        .color(t.muted),
                    ),
            )
            .child(
                text(format!(
                    "{} transcripts · {} meetings · {} dictionary words",
                    info.entry_count, info.meeting_count, info.dictionary_count
                ))
                .font(font(12.0, 480.0))
                .color(t.body),
            );

        for (i, note) in info.sanitizer_notes.iter().enumerate() {
            box_el = box_el.child(
                text(format!("• {note}"))
                    .key(format!("bk-sn-{i}"))
                    .font(font(11.5, 420.0))
                    .color(t.muted)
                    .wrap()
                    .w_full(),
            );
        }

        if valid {
            box_el = box_el.child(
                row().w_full().justify_end().gap(8.0).child(
                    pill_button(
                        t,
                        "bk-stage-open",
                        "Stage Restore & Restart…",
                        Some(&icons::REFRESH),
                        true,
                    )
                    .on_press(|s: &mut AppState| {
                        s.set_deep.restore_confirm_open = true;
                    }),
                ),
            );
        }
        c = c.child(box_el);
    }

    if let Some(msg) = &s.set_deep.restore_staged_message {
        c = c.child(
            row()
                .w_full()
                .padding(10.0)
                .radius(9.0)
                .fill(t.green_wash)
                .border(1.0, t.green.alpha(0.5))
                .child(
                    text(msg.clone())
                        .font(font(12.0, 520.0))
                        .color(t.green_text)
                        .wrap()
                        .w_full(),
                ),
        );
    }

    c
}

fn profile_import_card(s: &AppState, t: &Theme) -> El {
    let mut c = card(t)
        .gap(10.0)
        .child(section_label(t, "IMPORT OPENWHISPER DATA"))
        .child(
            text("Bring over transcripts, meetings, dictionary, and settings from an earlier OpenWhisper data folder.")
                .font(font(12.0, 420.0))
                .color(t.muted),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "imp-src-in",
                        "Choose old OpenWhisper data folder…",
                        &s.set_deep.profile_import_path,
                        |s| &mut s.set_deep.profile_import_path,
                    )
                    .grow(1.0),
                )
                .child(
                    pill_button(t, "imp-browse", "Browse…", Some(&icons::FOLDER), false).on_press(
                        |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.pick_folder(FolderPickTarget::ProfileImportSource);
                            }
                        },
                    ),
                )
                .child(
                    pill_button(t, "imp-review", "Review", Some(&icons::SEARCH), false).on_press(
                        |s: &mut AppState, tx: &mut Tx| {
                            let path = s.set_deep.profile_import_path.text.trim().to_string();
                            if path.is_empty() {
                                s.toast("Choose a data folder first", ToastTone::Warning, tx);
                                return;
                            }
                            if let Some(b) = s.backend.clone() {
                                s.set_deep.profile_import_busy = true;
                                b.inspect_profile_import(path);
                            }
                        },
                    ),
                ),
        );

    if let Some(entries) = s.set_deep.profile_import_entries {
        let mut custom_box = col().w_full().gap(6.0);
        for (kind, title) in [
            ("meetings", "Meeting recordings"),
            ("recordings", "Dictation audio"),
            ("captures", "Walkthroughs & screenshots"),
        ] {
            let selected_path = match kind {
                "meetings" => s.set_deep.profile_import_selected.meetings.as_ref(),
                "recordings" => s.set_deep.profile_import_selected.recordings.as_ref(),
                "captures" => s.set_deep.profile_import_selected.captures.as_ref(),
                _ => None,
            }
            .or_else(|| {
                s.set_deep
                    .profile_import_suggested
                    .as_ref()
                    .and_then(|sf| match kind {
                        "meetings" => sf.meetings.as_ref(),
                        "recordings" => sf.recordings.as_ref(),
                        "captures" => sf.captures.as_ref(),
                        _ => None,
                    })
            })
            .map(|p| p.display().to_string());
            custom_box = custom_box.child(
                row()
                    .key(format!("imp-cf-{kind}"))
                    .w_full()
                    .center_y()
                    .justify_between()
                    .gap(8.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(1.0)
                            .child(text(title).font(font(12.0, 540.0)).color(t.text))
                            .child(
                                text(
                                    selected_path
                                        .unwrap_or_else(|| "Default inside old folder".to_string()),
                                )
                                .font(font(11.0, 420.0))
                                .color(t.muted)
                                .truncate()
                                .w_full(),
                            ),
                    )
                    .child(
                        pill_button(
                            t,
                            format!("imp-cf-pick-{kind}"),
                            "Choose…",
                            Some(&icons::FOLDER),
                            false,
                        )
                        .on_press(move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.pick_folder(FolderPickTarget::ProfileImportCustom(
                                    kind.to_string(),
                                ));
                            }
                        }),
                    ),
            );
        }

        c = c.child(
            col()
                .w_full()
                .padding(10.0)
                .gap(8.0)
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(
                            text(format!(
                                "{entries} transcript(s) found. Replaces local data on next restart."
                            ))
                            .font(font(12.0, 540.0))
                            .color(t.text),
                        )
                        .child(
                            pill_button(
                                t,
                                "imp-run",
                                if s.set_deep.profile_import_busy {
                                    "Preparing…"
                                } else {
                                    "Prepare Import"
                                },
                                Some(&icons::DOWNLOAD),
                                true,
                            )
                            .on_press(|s: &mut AppState| {
                                let path = s.set_deep.profile_import_path.text.trim().to_string();
                                let folders = s.set_deep.profile_import_selected.clone();
                                if let Some(b) = s.backend.clone() {
                                    s.set_deep.profile_import_busy = true;
                                    b.run_profile_import(path, folders);
                                }
                            }),
                        ),
                )
                .child(divider(t))
                .child(custom_box),
        );
    }

    if let Some(status) = &s.set_deep.profile_import_status {
        c = c.child(
            text(status.clone())
                .font(font(12.0, 480.0))
                .color(t.accent_soft)
                .wrap()
                .w_full(),
        );
    }
    c
}

fn logs_and_reset_card(t: &Theme) -> El {
    card(t)
        .gap(10.0)
        .child(section_label(t, "LOGS & FACTORY RESET"))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    pill_button(
                        t,
                        "set-open-logs",
                        "Open Logs Folder",
                        Some(&icons::FOLDER),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.open_logs_folder();
                        }
                    }),
                )
                .child(
                    pill_button(
                        t,
                        "set-reveal-log",
                        "Reveal Log Export",
                        Some(&icons::EXTERNAL_LINK),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        let exported = s.set_deep.last_exported_log_path.clone();
                        if let Some(b) = s.backend.clone() {
                            b.reveal_log_export(exported);
                        }
                    }),
                )
                .child(
                    pill_button(
                        t,
                        "set-review-logs",
                        "Review & Redact Logs",
                        Some(&icons::SHIELD),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.begin_log_review(true);
                        } else {
                            s.log_review = Some(crate::pages::extra_modals::sample_log_review());
                        }
                    }),
                ),
        )
        .child(divider(t))
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text("Reset all settings to defaults")
                                .font(font(13.0, 580.0))
                                .color(t.text),
                        )
                        .child(
                            text("Restore preferences to factory defaults. Your history, meetings, and walkthroughs remain untouched.")
                                .font(font(12.0, 420.0))
                                .color(t.muted)
                                .wrap()
                                .w_full(),
                        ),
                )
                .child(
                    danger_button(t, "set-reset-all", "Reset Settings…", Some(&icons::REFRESH))
                        .on_press(|s: &mut AppState| {
                            s.set_deep.reset_settings_confirm_open = true;
                        }),
                ),
        )
}

// =============================================================================
// 5. Overlay Modals Hooked into `shell.rs`
// =============================================================================

#[must_use]
pub fn overlay_modal(s: &AppState, t: &Theme, size: [f32; 2]) -> Option<El> {
    if let Some(el) = rotate_secret_confirm_modal(s, t, size) {
        return Some(el);
    }
    if let Some((id, name)) = &s.set_deep.action_delete_confirm {
        return Some(action_delete_confirm_modal(
            t,
            id.clone(),
            name.clone(),
            size,
        ));
    }
    if s.set_deep.action_draft.is_some() {
        return Some(rich_action_editor_modal(s, t, size));
    }
    if s.set_deep.action_gallery_open {
        return Some(action_gallery_modal(s, t, size));
    }
    if s.set_deep.hook_editor.is_some() {
        return Some(hook_editor_modal(s, t, size));
    }
    if let Some((id, digest, name)) = &s.set_deep.plugin_trust_confirm {
        return Some(plugin_trust_modal(
            t,
            id.clone(),
            digest.clone(),
            name.clone(),
            size,
        ));
    }
    if let Some((id, digest, name)) = &s.set_deep.plugin_remove_confirm {
        return Some(plugin_remove_modal(
            t,
            id.clone(),
            digest.clone(),
            name.clone(),
            size,
        ));
    }
    if s.set_deep.plugin_details_id.is_some() {
        return Some(plugin_details_modal(s, t, size));
    }
    if s.set_deep.mcp_confirm_start_open {
        return Some(local_mcp_confirm_modal(s, t, size));
    }
    if s.set_deep.cleanup_runner_consent.is_some() {
        return Some(cleanup_runner_consent_modal(s, t, size));
    }
    if s.set_deep.profile_trial.is_some() {
        return Some(profile_trial_modal(s, t, size));
    }
    if s.set_deep.binding_hotkey_modal.is_some() {
        return Some(binding_hotkey_modal(s, t, size));
    }
    if s.set_deep.pending_folder_change.is_some() {
        return Some(folder_move_confirm_modal(s, t, size));
    }
    if s.set_deep.restore_confirm_open {
        return Some(restore_confirm_modal(s, t, size));
    }
    if s.set_deep.reset_settings_confirm_open {
        return Some(reset_settings_confirm_modal(t, size));
    }
    None
}

/// Dismiss the top-most Settings nested overlay modal (returns `true` if one was closed).
pub fn dismiss_top_overlay(s: &mut AppState) -> bool {
    if let Some(draft) = &mut s.set_deep.action_draft
        && draft.confirm_rotate_secret
    {
        draft.confirm_rotate_secret = false;
        return true;
    }
    if let Some(ed) = &mut s.set_deep.hook_editor
        && ed.confirm_rotate_secret
    {
        ed.confirm_rotate_secret = false;
        return true;
    }
    if s.set_deep.action_delete_confirm.is_some() {
        s.set_deep.action_delete_confirm = None;
        return true;
    }
    if s.set_deep.action_draft.is_some() {
        s.set_deep.action_draft = None;
        return true;
    }
    if s.set_deep.action_gallery_open {
        s.set_deep.action_gallery_open = false;
        return true;
    }
    if s.set_deep.hook_editor.is_some() {
        s.set_deep.hook_editor = None;
        return true;
    }
    if s.set_deep.plugin_trust_confirm.is_some() {
        s.set_deep.plugin_trust_confirm = None;
        return true;
    }
    if s.set_deep.plugin_remove_confirm.is_some() {
        s.set_deep.plugin_remove_confirm = None;
        return true;
    }
    if s.set_deep.plugin_details_id.is_some() {
        s.set_deep.plugin_details_id = None;
        return true;
    }
    if s.set_deep.mcp_confirm_start_open {
        s.set_deep.mcp_confirm_start_open = false;
        return true;
    }
    if s.set_deep.cleanup_runner_consent.is_some() {
        s.set_deep.cleanup_runner_consent = None;
        return true;
    }
    if s.set_deep.profile_trial.is_some() {
        s.set_deep.profile_trial = None;
        return true;
    }
    if s.set_deep.binding_hotkey_modal.is_some() {
        s.close_hotkey_capture();
        return true;
    }
    if s.set_deep.pending_folder_change.is_some() {
        s.set_deep.pending_folder_change = None;
        return true;
    }
    if s.set_deep.restore_confirm_open {
        s.set_deep.restore_confirm_open = false;
        return true;
    }
    if s.set_deep.reset_settings_confirm_open {
        s.set_deep.reset_settings_confirm_open = false;
        return true;
    }
    false
}

fn rotate_secret_confirm_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> Option<El> {
    if let Some(draft) = &s.set_deep.action_draft
        && draft.confirm_rotate_secret
    {
        let id = draft.id.clone();
        let body = col()
            .w_full()
            .padding(20.0)
            .gap(14.0)
            .child(
                text("Your receiver will need the new signing secret before it accepts requests again.")
                    .font(font(13.0, 440.0))
                    .color(t.body)
                    .wrap()
                    .w_full(),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(8.0)
                    .child(
                        pill_button(t, "rot-act-cancel", "Cancel", None, false).on_press(
                            |s: &mut AppState| {
                                if let Some(d) = &mut s.set_deep.action_draft {
                                    d.confirm_rotate_secret = false;
                                }
                            },
                        ),
                    )
                    .child(
                        pill_button(
                            t,
                            "rot-act-go",
                            "Make New Secret",
                            Some(&icons::KEY),
                            true,
                        )
                        .on_press(move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.action_signing_secret(id.clone(), true);
                            }
                        }),
                    ),
            );
        return Some(modal_shell(
            t,
            "rotate-action-secret",
            "Rotate Action Signing Secret?",
            ((w - 64.0).min(460.0), (h - 64.0).min(220.0)),
            |s, _| {
                if let Some(d) = &mut s.set_deep.action_draft {
                    d.confirm_rotate_secret = false;
                }
            },
            body,
        ));
    }
    if let Some(ed) = &s.set_deep.hook_editor
        && ed.confirm_rotate_secret
    {
        let id = ed.id.clone();
        let body = col()
            .w_full()
            .padding(20.0)
            .gap(14.0)
            .child(
                text("Generate a new webhook signing secret? Your receiver must be updated with the new secret.")
                    .font(font(13.0, 440.0))
                    .color(t.body)
                    .wrap()
                    .w_full(),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(8.0)
                    .child(
                        pill_button(t, "rot-hk-cancel", "Cancel", None, false).on_press(
                            |s: &mut AppState| {
                                if let Some(e) = &mut s.set_deep.hook_editor {
                                    e.confirm_rotate_secret = false;
                                }
                            },
                        ),
                    )
                    .child(
                        pill_button(
                            t,
                            "rot-hk-go",
                            "Rotate & Copy Secret",
                            Some(&icons::KEY),
                            true,
                        )
                        .on_press(move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.webhook_secret(id.clone(), true);
                            }
                        }),
                    ),
            );
        return Some(modal_shell(
            t,
            "rotate-hook-secret",
            "Rotate Webhook Signing Secret?",
            ((w - 64.0).min(460.0), (h - 64.0).min(220.0)),
            |s, _| {
                if let Some(e) = &mut s.set_deep.hook_editor {
                    e.confirm_rotate_secret = false;
                }
            },
            body,
        ));
    }
    None
}

fn action_delete_confirm_modal(t: &Theme, id: String, name: String, [w, h]: [f32; 2]) -> El {
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            text(format!(
                "Delete \"{name}\" and release its shortcut and signing secret?"
            ))
            .font(font(13.0, 450.0))
            .color(t.body)
            .wrap()
            .w_full(),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "del-act-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.action_delete_confirm = None),
                )
                .child(
                    danger_button(t, "del-act-ok", "Delete Action", Some(&icons::TRASH)).on_press(
                        move |s: &mut AppState| {
                            s.set_deep.action_delete_confirm = None;
                            if let Some(b) = s.backend.clone() {
                                b.delete_automation_action(id.clone());
                                b.action_library();
                            } else {
                                s.automation_actions.retain(|a| a.id != id);
                            }
                        },
                    ),
                ),
        );
    modal_shell(
        t,
        "action-del-confirm",
        "Delete Action?",
        ((w - 64.0).min(460.0), (h - 64.0).min(210.0)),
        |s, _| s.set_deep.action_delete_confirm = None,
        body,
    )
}

fn action_gallery_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let presets: Vec<ActionPreset> = s
        .set_deep
        .action_library
        .as_ref()
        .map(|l| l.presets.clone())
        .unwrap_or_else(ow_automation::actions::action_presets);

    let mut body = col().w_full().padding(18.0).gap(10.0).child(
        text("Choose a starting preset to customize:")
            .font(font(12.5, 450.0))
            .color(t.muted),
    );

    for preset in presets {
        let disabled = preset.kind == ActionKind::Scripts;
        let p_clone = preset.clone();
        body = body.child(
            row()
                .key(format!("preset-{}", preset.id))
                .role("button")
                .label(preset.name.clone())
                .focusable(!disabled)
                .w_full()
                .padding(12.0)
                .gap(10.0)
                .center_y()
                .justify_between()
                .radius(10.0)
                .fill(t.field)
                .border(1.0, t.border)
                .hover_fill(if disabled { t.field } else { t.hover })
                .on_press(move |s: &mut AppState| {
                    if disabled {
                        return;
                    }
                    let draft = Action {
                        id: if p_clone.id == "agent" {
                            "agent".to_string()
                        } else {
                            String::new()
                        },
                        name: p_clone.name.clone(),
                        kind: p_clone.kind,
                        params: p_clone.params.clone(),
                        hotkey: String::new(),
                        shaping: p_clone.shaping.clone(),
                        spoken_names: Vec::new(),
                        description: p_clone.description.clone(),
                        enabled: true,
                    };
                    s.set_deep.action_gallery_open = false;
                    s.set_deep.action_draft = Some(ActionEditModalState::from_action(draft, None));
                })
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
                                    text(preset.name.clone())
                                        .font(font(13.0, 620.0))
                                        .color(if disabled { t.faint } else { t.text }),
                                )
                                .child(badge(preset.kind.wire_name(), t.accent_soft, t.tint)),
                        )
                        .child(
                            text(preset.description.clone())
                                .font(font(11.5, 420.0))
                                .color(t.muted)
                                .wrap()
                                .w_full(),
                        ),
                )
                .child(icon(&icons::CHEVRON_RIGHT, 15.0).color(t.muted)),
        );
    }

    modal_shell(
        t,
        "action-gallery-modal",
        "Action Presets",
        ((w - 56.0).min(620.0), (h - 56.0).min(560.0)),
        |s, _| s.set_deep.action_gallery_open = false,
        scroll_area("action-gallery-scroll", body),
    )
}

fn rich_action_editor_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(ed) = &s.set_deep.action_draft else {
        return el();
    };
    let is_edit = ed.baseline.is_some();
    let kind = ed.kind;
    let action_id = ed.id.clone();

    let mut kind_row = row().w_full().gap(6.0);
    for (k, lbl) in [
        (ActionKind::Webhook, "Webhook"),
        (ActionKind::RunProgram, "Program"),
        (ActionKind::OpenUrl, "Open Link"),
        (ActionKind::InstalledAgent, "AI Agent"),
        (ActionKind::CopyOnly, "Clipboard"),
    ] {
        let on = kind == k;
        kind_row = kind_row.child(
            pill_button(t, format!("ra-kind-{lbl}"), lbl, None, on)
                .grow(1.0)
                .on_press(move |s: &mut AppState| {
                    if let Some(d) = &mut s.set_deep.action_draft
                        && d.baseline.is_none()
                    {
                        d.kind = k;
                    }
                }),
        );
    }

    let mut body = col()
        .w_full()
        .padding(18.0)
        .gap(11.0)
        .child(section_label(t, "ACTION NAME"))
        .child(single_line_input(
            t,
            "ra-name",
            "e.g. Send to Slack, Ask Claude…",
            &ed.name,
            |s| &mut s.set_deep.action_draft.as_mut().expect("draft").name,
        ));

    if !is_edit {
        body = body.child(section_label(t, "KIND")).child(kind_row);
    } else {
        body = body.child(
            row()
                .gap(6.0)
                .center_y()
                .child(section_label(t, "KIND:"))
                .child(badge(kind.wire_name(), t.accent_soft, t.tint)),
        );
    }

    // Kind-specific fields
    match kind {
        ActionKind::OpenUrl => {
            body = body
                .child(section_label(t, "LINK TEMPLATE (USE {text})"))
                .child(single_line_input(
                    t,
                    "ra-tpl",
                    "https://example.com/?q={text}",
                    &ed.template,
                    |s| &mut s.set_deep.action_draft.as_mut().expect("draft").template,
                ));
        }
        ActionKind::Webhook => {
            body = body
                .child(section_label(t, "WEBHOOK URL"))
                .child(single_line_input(
                    t,
                    "ra-url",
                    "https://example.com/hooks/openwhisper",
                    &ed.url,
                    |s| &mut s.set_deep.action_draft.as_mut().expect("draft").url,
                ))
                .child(output_target_selector(t, "ra-wh-out", &ed.output, false))
                .child(if is_edit {
                    let id_copy = action_id.clone();
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(section_label(t, "SIGNING SECRET"))
                        .child(
                            row()
                                .gap(6.0)
                                .child(
                                    pill_button(
                                        t,
                                        "ra-sec-copy",
                                        "Copy Secret",
                                        Some(&icons::COPY),
                                        false,
                                    )
                                    .on_press(
                                        move |s: &mut AppState| {
                                            if let Some(b) = s.backend.clone() {
                                                b.action_signing_secret(id_copy.clone(), false);
                                            }
                                        },
                                    ),
                                )
                                .child(
                                    pill_button(
                                        t,
                                        "ra-sec-rot",
                                        "Rotate Secret…",
                                        Some(&icons::KEY),
                                        false,
                                    )
                                    .on_press(
                                        |s: &mut AppState| {
                                            if let Some(d) = &mut s.set_deep.action_draft {
                                                d.confirm_rotate_secret = true;
                                            }
                                        },
                                    ),
                                ),
                        )
                } else {
                    text("Save the webhook first to copy or rotate its HMAC signing secret.")
                        .font(font(11.5, 420.0))
                        .color(t.muted)
                });
        }
        ActionKind::RunProgram => {
            body = body
                .child(section_label(t, "PROGRAM PATH"))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(
                            single_line_input(
                                t,
                                "ra-prog",
                                "Full path to executable or script",
                                &ed.program,
                                |s| &mut s.set_deep.action_draft.as_mut().expect("draft").program,
                            )
                            .grow(1.0),
                        )
                        .child(
                            pill_button(t, "ra-prog-pick", "Choose…", Some(&icons::FOLDER), false)
                                .on_press(|s: &mut AppState| {
                                    if let Some(b) = s.backend.clone() {
                                        b.pick_action_program(ProgramPickTarget::ActionEditor);
                                    }
                                }),
                        ),
                )
                .child(section_label(t, "ARGUMENTS (ONE PER LINE)"))
                .child(
                    el().w_full()
                        .h(68.0)
                        .padding(8.0)
                        .radius(9.0)
                        .fill(t.field)
                        .border(1.0, t.border)
                        .child(
                            text_input(&ed.args, font(12.0, 420.0).lh(17.0))
                                .key("ra-args")
                                .label("Arguments")
                                .w_full()
                                .color(t.text)
                                .placeholder("--flag\nvalue", t.faint)
                                .on_edit(|s: &mut AppState| {
                                    &mut s.set_deep.action_draft.as_mut().expect("draft").args
                                }),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .center_y()
                        .child(output_target_selector(t, "ra-pr-out", &ed.output, false).grow(1.0))
                        .child(
                            col()
                                .w(110.0)
                                .gap(4.0)
                                .child(section_label(t, "TIMEOUT (S)"))
                                .child(single_line_input(
                                    t,
                                    "ra-timeout",
                                    "30",
                                    &ed.timeout_s,
                                    |s| {
                                        &mut s
                                            .set_deep
                                            .action_draft
                                            .as_mut()
                                            .expect("draft")
                                            .timeout_s
                                    },
                                )),
                        ),
                );
        }
        ActionKind::InstalledAgent => {
            let mut ag_row = row().w_full().gap(6.0);
            for (aid, lbl) in [
                ("claude_code", "Claude Code"),
                ("codex", "Codex"),
                ("opencode_cli", "OpenCode"),
                ("remote_host", "Paired Host"),
            ] {
                let on = ed.agent == aid;
                ag_row = ag_row.child(
                    pill_button(t, format!("ra-ag-{aid}"), lbl, None, on)
                        .grow(1.0)
                        .on_press(move |s: &mut AppState| {
                            if let Some(d) = &mut s.set_deep.action_draft {
                                d.agent = aid.to_string();
                                if aid == "remote_host" {
                                    d.agent_mode = "ask".to_string();
                                    if d.output == "none" {
                                        d.output = "scratchpad".to_string();
                                    }
                                }
                            }
                        }),
                );
            }
            body = body
                .child(section_label(t, "CODING AGENT"))
                .child(ag_row)
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .child(
                            pill_button(
                                t,
                                "ra-amode-handoff",
                                "Open Session",
                                None,
                                ed.agent_mode != "ask",
                            )
                            .grow(1.0)
                            .on_press(|s: &mut AppState| {
                                if let Some(d) = &mut s.set_deep.action_draft
                                    && d.agent != "remote_host"
                                {
                                    d.agent_mode = "handoff".to_string();
                                }
                            }),
                        )
                        .child(
                            pill_button(
                                t,
                                "ra-amode-ask",
                                "Quick Answer",
                                None,
                                ed.agent_mode == "ask",
                            )
                            .grow(1.0)
                            .on_press(|s: &mut AppState| {
                                if let Some(d) = &mut s.set_deep.action_draft {
                                    d.agent_mode = "ask".to_string();
                                }
                            }),
                        ),
                );
            if ed.agent_mode == "ask" {
                body = body
                    .child(output_target_selector(t, "ra-ag-out", &ed.output, true))
                    .child(section_label(t, "MODEL (OPTIONAL)"))
                    .child(single_line_input(
                        t,
                        "ra-ag-model",
                        "Default model",
                        &ed.agent_model,
                        |s| &mut s.set_deep.action_draft.as_mut().expect("draft").agent_model,
                    ));
            } else {
                body = body
                    .child(
                        row()
                            .w_full()
                            .gap(8.0)
                            .child(
                                single_line_input(
                                    t,
                                    "ra-ag-folder",
                                    "Working folder (optional)…",
                                    &ed.agent_folder,
                                    |s| {
                                        &mut s
                                            .set_deep
                                            .action_draft
                                            .as_mut()
                                            .expect("draft")
                                            .agent_folder
                                    },
                                )
                                .grow(1.0),
                            )
                            .child(
                                pill_button(
                                    t,
                                    "ra-ag-fpick",
                                    "Choose…",
                                    Some(&icons::FOLDER),
                                    false,
                                )
                                .on_press(|s: &mut AppState| {
                                    if let Some(b) = s.backend.clone() {
                                        b.pick_folder(FolderPickTarget::ActionWorkingFolder);
                                    }
                                }),
                            ),
                    )
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .justify_between()
                            .child(
                                text("Include selected text as context")
                                    .font(font(12.5, 500.0))
                                    .color(t.text),
                            )
                            .child(switch(
                                t,
                                "ra-ag-sel",
                                "Include selected text",
                                ed.agent_include_selection,
                                |s, _| {
                                    if let Some(d) = &mut s.set_deep.action_draft {
                                        d.agent_include_selection = !d.agent_include_selection;
                                    }
                                },
                            )),
                    );
            }
        }
        ActionKind::CopyOnly | ActionKind::ClaudeChannel | ActionKind::Scripts => {}
    }

    // Shaping mode selector
    let mut shaping_row = row().w_full().gap(6.0);
    for (mode, lbl) in [
        ("cleanup", "Cleaned up"),
        ("raw", "Raw"),
        ("profile", "Profile"),
        ("transform", "Transform"),
    ] {
        let on = ed.shaping_mode == mode;
        shaping_row = shaping_row.child(
            pill_button(t, format!("ra-shp-{mode}"), lbl, None, on)
                .grow(1.0)
                .on_press(move |s: &mut AppState| {
                    let first_prof = s.profiles.first().map(|p| p.id.clone()).unwrap_or_default();
                    let first_tr = s
                        .set_deep
                        .transforms
                        .first()
                        .map(|t| t.id.clone())
                        .unwrap_or_default();
                    if let Some(d) = &mut s.set_deep.action_draft {
                        d.shaping_mode = mode.to_string();
                        if mode == "profile" && d.shaping_target_id.is_empty() {
                            d.shaping_target_id = first_prof;
                        } else if mode == "transform" && d.shaping_target_id.is_empty() {
                            d.shaping_target_id = first_tr;
                        }
                    }
                }),
        );
    }

    body = body
        .child(section_label(t, "HOW YOUR WORDS ARE PREPARED"))
        .child(shaping_row);

    if ed.shaping_mode == "profile" && !s.profiles.is_empty() {
        let mut p_row = row().w_full().gap(6.0);
        for p in s.profiles.iter().take(6) {
            let pid = p.id.clone();
            let on = ed.shaping_target_id == p.id;
            p_row = p_row.child(
                pill_button(t, format!("ra-shprof-{}", p.id), p.name.clone(), None, on).on_press(
                    move |s: &mut AppState| {
                        if let Some(d) = &mut s.set_deep.action_draft {
                            d.shaping_target_id = pid.clone();
                        }
                    },
                ),
            );
        }
        body = body.child(p_row);
    } else if ed.shaping_mode == "transform" && !s.set_deep.transforms.is_empty() {
        let mut tr_row = row().w_full().gap(6.0);
        for tr in s.set_deep.transforms.iter().take(6) {
            let tid = tr.id.clone();
            let on = ed.shaping_target_id == tr.id;
            tr_row = tr_row.child(
                pill_button(t, format!("ra-shtr-{}", tr.id), tr.name.clone(), None, on).on_press(
                    move |s: &mut AppState| {
                        if let Some(d) = &mut s.set_deep.action_draft {
                            d.shaping_target_id = tid.clone();
                        }
                    },
                ),
            );
        }
        body = body.child(tr_row);
    }

    body = body
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    col()
                        .grow(1.0)
                        .gap(4.0)
                        .child(section_label(t, "SHORTCUT (OPTIONAL)"))
                        .child(single_line_input(
                            t,
                            "ra-hk",
                            "e.g. Ctrl+Alt+K",
                            &ed.hotkey,
                            |s| &mut s.set_deep.action_draft.as_mut().expect("draft").hotkey,
                        )),
                )
                .child(
                    col()
                        .grow(1.0)
                        .gap(4.0)
                        .child(section_label(t, "SPOKEN NAMES (COMMA-SEPARATED)"))
                        .child(single_line_input(
                            t,
                            "ra-spoken",
                            "Claude, ask Claude",
                            &ed.spoken_names,
                            |s| {
                                &mut s
                                    .set_deep
                                    .action_draft
                                    .as_mut()
                                    .expect("draft")
                                    .spoken_names
                            },
                        )),
                ),
        )
        .child(section_label(t, "DESCRIPTION"))
        .child(single_line_input(
            t,
            "ra-desc",
            "Helps Route by Voice choose this action…",
            &ed.description,
            |s| &mut s.set_deep.action_draft.as_mut().expect("draft").description,
        ))
        .child(divider(t))
        .child(section_label(t, "LIVE TRIAL"))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "ra-sample",
                        "Sample dictated text…",
                        &ed.sample_text,
                        |s| &mut s.set_deep.action_draft.as_mut().expect("draft").sample_text,
                    )
                    .grow(1.0),
                )
                .child(
                    if let Some(handle) = s.set_deep.active_action_trial.clone() {
                        danger_button(t, "ra-stop-trial", "Stop Test", Some(&icons::SQUARE))
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.cancel_action_trial(handle.clone());
                                } else {
                                    s.set_deep.active_action_trial = None;
                                }
                            })
                    } else {
                        pill_button(
                            t,
                            "ra-try-btn",
                            if ed.trial_busy { "Trying…" } else { "Try It" },
                            Some(&icons::PLAY),
                            false,
                        )
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            let Some(draft) = &mut s.set_deep.action_draft else {
                                return;
                            };
                            let edit = draft.to_action_edit();
                            let sample = draft.sample_text.text.clone();
                            draft.trial_busy = true;
                            draft.trial_error = None;
                            draft.trial_status = Some("Running trial…".into());
                            if let Some(b) = s.backend.clone() {
                                b.try_action_edit(edit, sample, None);
                            } else {
                                draft.trial_busy = false;
                                draft.trial_status = Some("Trial completed (demo mode)".into());
                                s.toast("Action trial completed", ToastTone::Success, tx);
                            }
                        })
                    },
                ),
        );

    if let Some(st) = &ed.trial_status {
        body = body.child(
            row()
                .w_full()
                .padding(9.0)
                .radius(8.0)
                .fill(t.tint)
                .border(1.0, t.accent.alpha(0.4))
                .child(
                    text(st.clone())
                        .font(font(12.0, 480.0))
                        .color(t.text)
                        .wrap()
                        .w_full(),
                ),
        );
    }
    if let Some(err) = ed.trial_error.as_ref().or(ed.save_error.as_ref()) {
        body = body.child(
            row()
                .w_full()
                .padding(9.0)
                .radius(8.0)
                .fill(t.red_wash)
                .border(1.0, t.red.alpha(0.45))
                .child(
                    text(err.clone())
                        .font(font(12.0, 500.0))
                        .color(t.red_text)
                        .wrap()
                        .w_full(),
                ),
        );
    }

    body = body.child(divider(t)).child(
        row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .child(pill_button(t, "ra-cancel", "Cancel", None, false).on_press(
                |s: &mut AppState| {
                    if let (Some(b), Some(h)) =
                        (s.backend.clone(), s.set_deep.active_action_trial.take())
                    {
                        b.cancel_action_trial(h);
                    }
                    s.set_deep.action_draft = None;
                },
            ))
            .child(
                pill_button(
                    t,
                    "ra-save",
                    if ed.saving {
                        "Saving…"
                    } else {
                        "Save Action"
                    },
                    Some(&icons::SAVE),
                    true,
                )
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    if let (Some(b), Some(h)) =
                        (s.backend.clone(), s.set_deep.active_action_trial.take())
                    {
                        b.cancel_action_trial(h);
                    }
                    let Some(draft) = &mut s.set_deep.action_draft else {
                        return;
                    };
                    let edit = draft.to_action_edit();
                    if edit.draft.name.is_empty() {
                        draft.save_error = Some("Action name is required.".into());
                        return;
                    }
                    draft.saving = true;
                    draft.save_error = None;
                    if let Some(b) = s.backend.clone() {
                        b.save_action_edit(edit);
                    } else {
                        s.set_deep.action_draft = None;
                        s.toast("Saved action (demo mode)", ToastTone::Success, tx);
                    }
                }),
            ),
    );

    modal_shell(
        t,
        "rich-action-editor",
        if is_edit {
            "Edit Automation Action"
        } else {
            "New Automation Action"
        },
        ((w - 52.0).min(680.0), (h - 52.0).min(620.0)),
        |s, _| {
            if let (Some(b), Some(h)) = (s.backend.clone(), s.set_deep.active_action_trial.take()) {
                b.cancel_action_trial(h);
            }
            s.set_deep.action_draft = None;
        },
        scroll_area("ra-scroll", body),
    )
}

fn output_target_selector(t: &Theme, key: &'static str, current: &str, skip_none: bool) -> El {
    let mut r = row().w_full().gap(5.0);
    for (val, lbl) in [
        ("none", "None"),
        ("paste", "Paste"),
        ("scratchpad", "Scratchpad"),
        ("notice", "Notice"),
        ("clipboard", "Clipboard"),
    ] {
        if skip_none && val == "none" {
            continue;
        }
        let on = current == val;
        r = r.child(
            pill_button(t, format!("{key}-{val}"), lbl, None, on)
                .grow(1.0)
                .on_press(move |s: &mut AppState| {
                    if let Some(d) = &mut s.set_deep.action_draft {
                        d.output = val.to_string();
                    }
                }),
        );
    }
    col()
        .w_full()
        .gap(5.0)
        .child(section_label(t, "REPLY / OUTPUT GOES TO"))
        .child(r)
}

fn hook_editor_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(ed) = &s.set_deep.hook_editor else {
        return el();
    };
    let is_new = ed.id.is_empty();
    let kind = ed.kind;
    let id_owned = ed.id.clone();
    let uses_program = kind == HookKind::Program
        || (kind == HookKind::Filter && ed.filter_kind == FilterKind::Program);
    let event_types = s
        .hooks_state
        .as_ref()
        .map(|h| h.event_types.clone())
        .unwrap_or_else(|| {
            vec![
                (
                    "transcription.completed".into(),
                    "When a dictation finishes".into(),
                ),
                ("meeting.ended".into(), "When a meeting ends".into()),
                (
                    "walkthrough.finished".into(),
                    "When a walkthrough finishes".into(),
                ),
            ]
        });

    let mut body = col()
        .w_full()
        .padding(18.0)
        .gap(11.0)
        .child(section_label(t, "NAME"))
        .child(single_line_input(
            t,
            "hk-ed-name",
            "Hook name…",
            &ed.name,
            |s| &mut s.set_deep.hook_editor.as_mut().expect("hook ed").name,
        ));

    if kind == HookKind::Filter {
        body = body
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .child(
                        pill_button(
                            t,
                            "hk-fk-http",
                            "HTTP URL",
                            None,
                            ed.filter_kind == FilterKind::Http,
                        )
                        .grow(1.0)
                        .on_press(|s: &mut AppState| {
                            if let Some(e) = &mut s.set_deep.hook_editor {
                                e.filter_kind = FilterKind::Http;
                            }
                        }),
                    )
                    .child(
                        pill_button(
                            t,
                            "hk-fk-prog",
                            "Program",
                            None,
                            ed.filter_kind == FilterKind::Program,
                        )
                        .grow(1.0)
                        .on_press(|s: &mut AppState| {
                            if let Some(e) = &mut s.set_deep.hook_editor {
                                e.filter_kind = FilterKind::Program;
                            }
                        }),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .child(
                        pill_button(
                            t,
                            "hk-fs-before",
                            "Before Cleanup",
                            None,
                            ed.filter_stage == FilterStage::BeforeCleanup,
                        )
                        .grow(1.0)
                        .on_press(|s: &mut AppState| {
                            if let Some(e) = &mut s.set_deep.hook_editor {
                                e.filter_stage = FilterStage::BeforeCleanup;
                            }
                        }),
                    )
                    .child(
                        pill_button(
                            t,
                            "hk-fs-after",
                            "After Cleanup",
                            None,
                            ed.filter_stage == FilterStage::AfterCleanup,
                        )
                        .grow(1.0)
                        .on_press(|s: &mut AppState| {
                            if let Some(e) = &mut s.set_deep.hook_editor {
                                e.filter_stage = FilterStage::AfterCleanup;
                            }
                        }),
                    ),
            );
    }

    if uses_program {
        body = body
            .child(section_label(t, "PROGRAM PATH"))
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        single_line_input(
                            t,
                            "hk-ed-prog",
                            "Full path to program…",
                            &ed.program,
                            |s| &mut s.set_deep.hook_editor.as_mut().expect("hook ed").program,
                        )
                        .grow(1.0),
                    )
                    .child(
                        pill_button(t, "hk-ed-pick", "Browse…", Some(&icons::FOLDER), false)
                            .on_press(|s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.pick_action_program(ProgramPickTarget::HookEditor);
                                }
                            }),
                    ),
            )
            .child(section_label(t, "ARGUMENTS (ONE PER LINE)"))
            .child(
                el().w_full()
                    .h(62.0)
                    .padding(8.0)
                    .radius(9.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(
                        text_input(&ed.args, font(12.0, 420.0).lh(17.0))
                            .key("hk-ed-args")
                            .label("Arguments")
                            .w_full()
                            .color(t.text)
                            .on_edit(|s: &mut AppState| {
                                &mut s.set_deep.hook_editor.as_mut().expect("hook ed").args
                            }),
                    ),
            );
    } else {
        body = body
            .child(section_label(t, "ENDPOINT URL"))
            .child(single_line_input(
                t,
                "hk-ed-url",
                "https://…",
                &ed.url,
                |s| &mut s.set_deep.hook_editor.as_mut().expect("hook ed").url,
            ));
    }

    if kind == HookKind::Program || kind == HookKind::Filter {
        body = body
            .child(section_label(
                t,
                if kind == HookKind::Filter {
                    "TIMEOUT (MILLISECONDS)"
                } else {
                    "TIMEOUT (SECONDS)"
                },
            ))
            .child(single_line_input(
                t,
                "hk-ed-to",
                if kind == HookKind::Filter {
                    "1500"
                } else {
                    "30"
                },
                &ed.timeout,
                |s| &mut s.set_deep.hook_editor.as_mut().expect("hook ed").timeout,
            ));
    }

    if kind != HookKind::Filter {
        let mut ev_list = col().w_full().gap(5.0).child(section_label(t, "EVENTS"));
        for (ev_key, ev_about) in event_types {
            let checked = ed.events.iter().any(|e| e == &ev_key);
            let ek = ev_key.clone();
            ev_list = ev_list.child(
                row()
                    .key(format!("hk-ev-{ev_key}"))
                    .w_full()
                    .py(3.0)
                    .center_y()
                    .justify_between()
                    .child(text(ev_about).font(font(12.0, 480.0)).color(t.body))
                    .child(switch(
                        t,
                        format!("hk-ev-sw-{ev_key}"),
                        ev_key,
                        checked,
                        move |s, _| {
                            if let Some(e) = &mut s.set_deep.hook_editor {
                                if let Some(pos) = e.events.iter().position(|x| x == &ek) {
                                    e.events.remove(pos);
                                } else {
                                    e.events.push(ek.clone());
                                }
                            }
                        },
                    )),
            );
        }
        body = body.child(ev_list);
    }

    if kind == HookKind::Webhook && !is_new {
        let sec_id = id_owned.clone();
        body = body.child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    pill_button(
                        t,
                        "hk-sec-copy",
                        "Copy Signing Secret",
                        Some(&icons::COPY),
                        false,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.webhook_secret(sec_id.clone(), false);
                        }
                    }),
                )
                .child(
                    pill_button(t, "hk-sec-rot", "Rotate Secret…", Some(&icons::KEY), false)
                        .on_press(|s: &mut AppState| {
                            if let Some(e) = &mut s.set_deep.hook_editor {
                                e.confirm_rotate_secret = true;
                            }
                        }),
                ),
        );
    }

    if let Some(err) = &ed.error {
        body = body.child(
            text(err.clone())
                .font(font(12.0, 520.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    let del_id = id_owned.clone();
    body = body.child(divider(t)).child(
        row()
            .w_full()
            .gap(8.0)
            .child(if !is_new {
                danger_button(t, "hk-ed-del", "Delete", Some(&icons::TRASH)).on_press(
                    move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.delete_hook(kind, del_id.clone());
                        } else {
                            s.set_deep.hook_editor = None;
                        }
                    },
                )
            } else {
                el()
            })
            .child(el().grow(1.0))
            .child(
                pill_button(t, "hk-ed-cancel", "Cancel", None, false)
                    .on_press(|s: &mut AppState| s.set_deep.hook_editor = None),
            )
            .child(
                pill_button(
                    t,
                    "hk-ed-save",
                    if ed.saving { "Saving…" } else { "Save Hook" },
                    Some(&icons::SAVE),
                    true,
                )
                .on_press(|s: &mut AppState| {
                    let Some(ed) = &mut s.set_deep.hook_editor else {
                        return;
                    };
                    let args: Vec<String> = ed
                        .args
                        .text
                        .lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .map(str::to_string)
                        .collect();
                    let item = match ed.kind {
                        HookKind::Webhook => HookItem::Webhook(WebhookConfig {
                            id: ed.id.clone(),
                            name: ed.name.text.trim().to_string(),
                            url: ed.url.text.trim().to_string(),
                            events: ed.events.clone(),
                            enabled: ed.enabled,
                        }),
                        HookKind::Program => HookItem::Program(ProgramHookConfig {
                            id: ed.id.clone(),
                            name: ed.name.text.trim().to_string(),
                            program: ed.program.text.trim().to_string(),
                            args,
                            events: ed.events.clone(),
                            enabled: ed.enabled,
                            timeout_s: ed.timeout.text.trim().parse::<u32>().unwrap_or(30).max(1),
                        }),
                        HookKind::Filter => HookItem::Filter(TextFilterConfig {
                            id: ed.id.clone(),
                            name: ed.name.text.trim().to_string(),
                            kind: ed.filter_kind,
                            stage: ed.filter_stage,
                            url: ed.url.text.trim().to_string(),
                            program: ed.program.text.trim().to_string(),
                            args,
                            timeout_ms: ed
                                .timeout
                                .text
                                .trim()
                                .parse::<u32>()
                                .unwrap_or(1500)
                                .max(100),
                            enabled: ed.enabled,
                        }),
                    };
                    ed.saving = true;
                    ed.error = None;
                    if let Some(b) = s.backend.clone() {
                        b.save_hook(item);
                    } else {
                        s.set_deep.hook_editor = None;
                    }
                }),
            ),
    );

    let title = match (is_new, kind) {
        (true, HookKind::Webhook) => "Add Webhook",
        (false, HookKind::Webhook) => "Edit Webhook",
        (true, HookKind::Program) => "Add Program Hook",
        (false, HookKind::Program) => "Edit Program Hook",
        (true, HookKind::Filter) => "Add Text Filter",
        (false, HookKind::Filter) => "Edit Text Filter",
    };

    modal_shell(
        t,
        "hook-editor-modal",
        title,
        ((w - 56.0).min(580.0), (h - 56.0).min(580.0)),
        |s, _| s.set_deep.hook_editor = None,
        scroll_area("hk-ed-scroll", body),
    )
}

fn plugin_trust_modal(t: &Theme, id: String, digest: String, name: String, [w, h]: [f32; 2]) -> El {
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(
            text("This Python code runs with your account's permissions. It can read files, start programs, and send data over the network, including what you dictate.")
                .font(font(13.0, 460.0).lh(19.0))
                .color(t.body)
                .wrap()
                .w_full(),
        )
        .child(
            text("Only turn on plugins you trust. You can inspect the full source code in Details.")
                .font(font(12.0, 420.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "plug-trust-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.plugin_trust_confirm = None),
                )
                .child(
                    pill_button(
                        t,
                        "plug-trust-ok",
                        "I Trust This Code — Turn On",
                        Some(&icons::SHIELD),
                        true,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.change_plugin(id.clone(), digest.clone(), PluginChange::TurnOn);
                        } else {
                            s.set_deep.plugin_trust_confirm = None;
                        }
                    }),
                ),
        );
    modal_shell(
        t,
        "plugin-trust-modal",
        format!("Turn on \"{name}\"?"),
        ((w - 64.0).min(500.0), (h - 64.0).min(260.0)),
        |s, _| s.set_deep.plugin_trust_confirm = None,
        body,
    )
}

fn plugin_remove_modal(
    t: &Theme,
    id: String,
    digest: String,
    name: String,
    [w, h]: [f32; 2],
) -> El {
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            text(format!(
                "Remove plugin \"{name}\" and all its saved options?"
            ))
            .font(font(13.0, 450.0))
            .color(t.body),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "plug-rm-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.plugin_remove_confirm = None),
                )
                .child(
                    danger_button(t, "plug-rm-ok", "Remove Plugin", Some(&icons::TRASH)).on_press(
                        move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.change_plugin(id.clone(), digest.clone(), PluginChange::Remove);
                            } else {
                                s.set_deep.plugin_remove_confirm = None;
                            }
                        },
                    ),
                ),
        );
    modal_shell(
        t,
        "plugin-remove-modal",
        "Remove Plugin?",
        ((w - 64.0).min(460.0), (h - 64.0).min(210.0)),
        |s, _| s.set_deep.plugin_remove_confirm = None,
        body,
    )
}

fn plugin_details_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let target_id = s.set_deep.plugin_details_id.as_deref().unwrap_or("");
    let Some(inst) = s
        .plugins_state
        .as_ref()
        .and_then(|st| st.plugins.iter().find(|p| p.plugin.id == target_id))
    else {
        return el();
    };
    let p = &inst.plugin;
    let id_save = p.id.clone();
    let digest_save = p.digest.clone();
    let id_rm = p.id.clone();
    let digest_rm = p.digest.clone();
    let name_rm = p.name.clone();

    let mut body = col()
        .w_full()
        .padding(18.0)
        .gap(12.0)
        .child(
            text(p.description.clone())
                .font(font(13.0, 460.0))
                .color(t.body)
                .wrap()
                .w_full(),
        )
        .child(
            card(t)
                .gap(5.0)
                .child(home_kv_row(t, "Version", &p.version))
                .child(home_kv_row(t, "Origin", &p.origin))
                .child(home_kv_row(t, "Triggers", &p.triggers.join(", ")))
                .child(home_kv_row(t, "SHA-256", &p.digest)),
        );

    if !p.options.is_empty() {
        let mut opts_card = card(t).gap(8.0).child(section_label(t, "PLUGIN OPTIONS"));
        for key in p.options.keys() {
            let k_label = key.replace('_', " ");
            let k_clone = key.clone();
            match s.set_deep.plugin_option_drafts.get(key) {
                Some(PluginOptionDraft::Switch(cur)) => {
                    let cur_val = *cur;
                    opts_card = opts_card.child(
                        row()
                            .key(format!("popt-{key}"))
                            .w_full()
                            .center_y()
                            .justify_between()
                            .child(text(k_label.clone()).font(font(12.5, 520.0)).color(t.text))
                            .child(switch(
                                t,
                                format!("popt-sw-{key}"),
                                k_label,
                                cur_val,
                                move |s, _| {
                                    s.set_deep.plugin_option_drafts.insert(
                                        k_clone.clone(),
                                        PluginOptionDraft::Switch(!cur_val),
                                    );
                                },
                            )),
                    );
                }
                Some(PluginOptionDraft::Number(ed)) | Some(PluginOptionDraft::Text(ed)) => {
                    let range_hint = p
                        .ranges
                        .get(key)
                        .map(|(lo, hi)| format!(" ({lo}..{hi})"))
                        .unwrap_or_default();
                    let k_edit = key.clone();
                    opts_card = opts_card.child(
                        col()
                            .key(format!("popt-{key}"))
                            .w_full()
                            .gap(4.0)
                            .child(
                                text(format!("{k_label}{range_hint}"))
                                    .font(font(12.0, 540.0))
                                    .color(t.muted),
                            )
                            .child(
                                row()
                                    .w_full()
                                    .h(34.0)
                                    .px(10.0)
                                    .center_y()
                                    .radius(8.0)
                                    .fill(t.field)
                                    .border(1.0, t.border)
                                    .child(
                                        text_input(ed, font(12.5, 440.0))
                                            .key(format!("popt-in-{key}"))
                                            .label(k_label)
                                            .single_line()
                                            .grow(1.0)
                                            .color(t.text)
                                            .on_edit(move |s: &mut AppState| {
                                                match s
                                                    .set_deep
                                                    .plugin_option_drafts
                                                    .get_mut(&k_edit)
                                                {
                                                    Some(PluginOptionDraft::Number(e))
                                                    | Some(PluginOptionDraft::Text(e)) => e,
                                                    _ => &mut s.set_deep.plugin_local_path,
                                                }
                                            }),
                                    ),
                            ),
                    );
                }
                None => {}
            }
        }
        body = body.child(opts_card);
    }

    body = body
        .child(
            card(t)
                .gap(6.0)
                .child(section_label(t, "SOURCE CODE"))
                .child(
                    text(p.source.clone())
                        .font(font(11.0, 420.0).lh(16.0))
                        .color(t.body)
                        .wrap()
                        .w_full()
                        .selectable(true),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    danger_button(t, "plug-det-rm", "Remove…", Some(&icons::TRASH)).on_press(
                        move |s: &mut AppState| {
                            s.set_deep.plugin_remove_confirm =
                                Some((id_rm.clone(), digest_rm.clone(), name_rm.clone()));
                        },
                    ),
                )
                .child(el().grow(1.0))
                .child(
                    pill_button(t, "plug-det-close", "Close", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.plugin_details_id = None),
                )
                .child(if !p.options.is_empty() {
                    pill_button(t, "plug-det-save", "Save Options", Some(&icons::SAVE), true)
                        .on_press(move |s: &mut AppState| {
                            let options: BTreeMap<String, ow_automation::plugins::PluginOption> = s
                                .set_deep
                                .plugin_option_drafts
                                .iter()
                                .map(|(k, v)| (k.clone(), v.to_option()))
                                .collect();
                            if let Some(b) = s.backend.clone() {
                                b.change_plugin(
                                    id_save.clone(),
                                    digest_save.clone(),
                                    PluginChange::Options { options },
                                );
                            }
                        })
                } else {
                    el()
                }),
        );

    modal_shell(
        t,
        "plugin-details-modal",
        format!("Plugin: {}", p.name),
        ((w - 52.0).min(700.0), (h - 52.0).min(600.0)),
        |s, _| s.set_deep.plugin_details_id = None,
        scroll_area("plug-det-scroll", body),
    )
}

fn local_mcp_confirm_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let port = if s.settings.mcp_port == 0 {
        8767
    } else {
        s.settings.mcp_port
    };
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            text(format!(
                "Only this computer can connect at http://127.0.0.1:{port}/mcp."
            ))
            .font(font(13.0, 560.0))
            .color(t.text),
        )
        .child(
            row()
                .w_full()
                .padding(12.0)
                .radius(10.0)
                .fill(t.tint)
                .border(1.0, t.accent.alpha(0.45))
                .child(
                    text("Connected assistants can read saved dictations, meetings, and walkthroughs. Review write and recording permissions in Settings → Automation → API & MCP.")
                        .font(font(12.0, 440.0).lh(17.5))
                        .color(t.body)
                        .wrap()
                        .w_full(),
                ),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "mcp-start-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.mcp_confirm_start_open = false),
                )
                .child(
                    pill_button(t, "mcp-start-go", "Start MCP Session", Some(&icons::SERVER), true)
                        .on_press(|s: &mut AppState| {
                            s.set_deep.mcp_confirm_start_open = false;
                            if let Some(b) = s.backend.clone() {
                                b.set_server_enabled("mcp_server".into(), true);
                                b.preview_mcp_setup(s.set_deep.mcp_format.setup_kind());
                            }
                        }),
                ),
        );

    modal_shell(
        t,
        "local-mcp-confirm",
        "Start Local MCP Server Session?",
        ((w - 64.0).min(520.0), (h - 64.0).min(290.0)),
        |s, _| s.set_deep.mcp_confirm_start_open = false,
        body,
    )
}

fn cleanup_runner_consent_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(c) = s.set_deep.cleanup_runner_consent.clone() else {
        return el();
    };
    let dest = c.destination_label.clone();
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            text(format!(
                "Send dictated transcripts to \"{dest}\" for AI text cleanup?"
            ))
            .font(font(13.5, 580.0))
            .color(t.text)
            .wrap()
            .w_full(),
        )
        .child(
            text("Installed CLI agents execute under your local account and send text according to that agent's configuration.")
                .font(font(12.0, 430.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "cr-cons-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.cleanup_runner_consent = None),
                )
                .child(
                    pill_button(
                        t,
                        "cr-cons-approve",
                        "Approve & Apply Runner",
                        Some(&icons::CHECK),
                        true,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            s.set_deep.cleanup_runner_busy = true;
                            b.apply_cleanup_runner(
                                c.provider.clone(),
                                c.model.clone(),
                                c.agent_id.clone(),
                                true,
                            );
                        } else {
                            s.set_deep.cleanup_runner_consent = None;
                        }
                    }),
                ),
        );

    modal_shell(
        t,
        "cleanup-runner-consent",
        "Confirm Installed Agent Cleanup",
        ((w - 64.0).min(520.0), (h - 64.0).min(270.0)),
        |s, _| s.set_deep.cleanup_runner_consent = None,
        body,
    )
}

fn profile_trial_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(trial) = &s.set_deep.profile_trial else {
        return el();
    };
    let pname = trial.profile.name.clone();
    let mut body = col()
        .w_full()
        .padding(18.0)
        .gap(12.0)
        .child(section_label(t, "SAMPLE SPOKEN WORDS"))
        .child(
            el().w_full()
                .h(96.0)
                .padding(10.0)
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    text_input(&trial.sample_words, font(13.0, 420.0).lh(19.0))
                        .key("pt-sample-in")
                        .label("Sample spoken words")
                        .w_full()
                        .color(t.text)
                        .on_edit(|s: &mut AppState| {
                            &mut s
                                .set_deep
                                .profile_trial
                                .as_mut()
                                .expect("profile trial")
                                .sample_words
                        }),
                ),
        )
        .child(
            row().w_full().justify_end().child(
                pill_button(
                    t,
                    "pt-run-btn",
                    if trial.busy {
                        "Cleaning…"
                    } else {
                        "Try Cleanup Profile"
                    },
                    Some(&icons::WAND_SPARKLES),
                    true,
                )
                .on_press(|s: &mut AppState| {
                    let Some(pt) = &mut s.set_deep.profile_trial else {
                        return;
                    };
                    let words = pt.sample_words.text.clone();
                    let prof = pt.profile.clone();
                    pt.busy = true;
                    pt.error = None;
                    if let Some(b) = s.backend.clone() {
                        b.try_cleanup_profile(words, prof);
                    } else {
                        pt.busy = false;
                        pt.output = Some(
                            "Could we push the release to Thursday? The audio pipeline still needs one more pass."
                                .to_string(),
                        );
                    }
                }),
            ),
        );

    if let Some(out) = &trial.output {
        body = body.child(
            card(t)
                .gap(6.0)
                .child(section_label(t, "CLEANED OUTPUT"))
                .child(
                    text(out.clone())
                        .font(font(13.0, 450.0).lh(19.5))
                        .color(t.text)
                        .wrap()
                        .w_full()
                        .selectable(true),
                ),
        );
    }
    if let Some(err) = &trial.error {
        body = body.child(
            text(err.clone())
                .font(font(12.0, 500.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    modal_shell(
        t,
        "profile-trial-modal",
        format!("Try Profile: {pname}"),
        ((w - 56.0).min(600.0), (h - 56.0).min(480.0)),
        |s, _| s.set_deep.profile_trial = None,
        scroll_area("pt-scroll", body),
    )
}

fn binding_hotkey_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(m) = &s.set_deep.binding_hotkey_modal else {
        return el();
    };
    let kind = m.kind;
    let id = m.id.clone();
    let label = m.label.clone();

    let mut body = col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(
            text(format!(
                "Enter a shortcut chord (e.g. Ctrl+Alt+K) or clear to unbind \"{label}\"."
            ))
            .font(font(12.5, 440.0))
            .color(t.muted)
            .wrap()
            .w_full(),
        )
        .child(single_line_input(
            t,
            "bhk-in",
            "Ctrl+Alt+K",
            &m.input,
            |s| {
                &mut s
                    .set_deep
                    .binding_hotkey_modal
                    .as_mut()
                    .expect("binding modal")
                    .input
            },
        ));

    if let Some(err) = &m.error {
        body = body.child(
            text(err.clone())
                .font(font(12.0, 520.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    let id_clear = id.clone();
    body = body.child(
        row()
            .w_full()
            .gap(8.0)
            .child(
                pill_button(t, "bhk-clear", "Clear Shortcut", None, false).on_press(
                    move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.set_binding_hotkey(kind, id_clear.clone(), String::new());
                        } else {
                            s.set_deep.binding_hotkey_modal = None;
                        }
                    },
                ),
            )
            .child(el().grow(1.0))
            .child(
                pill_button(t, "bhk-cancel", "Cancel", None, false).on_press(|s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.set_hotkey_capture(false);
                    }
                    s.set_deep.binding_hotkey_modal = None;
                }),
            )
            .child(
                pill_button(
                    t,
                    "bhk-save",
                    if m.saving {
                        "Saving…"
                    } else {
                        "Save Shortcut"
                    },
                    Some(&icons::CHECK),
                    true,
                )
                .on_press(move |s: &mut AppState| {
                    let hk = s
                        .set_deep
                        .binding_hotkey_modal
                        .as_ref()
                        .map(|bm| bm.input.text.trim().to_string())
                        .unwrap_or_default();
                    if let Some(bm) = &mut s.set_deep.binding_hotkey_modal {
                        bm.saving = true;
                        bm.error = None;
                    }
                    if let Some(b) = s.backend.clone() {
                        b.set_binding_hotkey(kind, id.clone(), hk);
                    } else {
                        s.set_deep.binding_hotkey_modal = None;
                    }
                }),
            ),
    );

    modal_shell(
        t,
        "binding-hotkey-modal",
        "Set Binding Shortcut",
        ((w - 64.0).min(480.0), (h - 64.0).min(260.0)),
        |s, _| {
            if let Some(b) = s.backend.clone() {
                b.set_hotkey_capture(false);
            }
            s.set_deep.binding_hotkey_modal = None;
        },
        body,
    )
}

fn folder_move_confirm_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(pending) = s.set_deep.pending_folder_change.clone() else {
        return el();
    };
    let dest_label = if pending.path.is_empty() {
        "the default OpenWhisper folder".to_string()
    } else {
        pending.path.clone()
    };
    let kind_leave = pending.kind.clone();
    let path_leave = pending.path.clone();
    let kind_move = pending.kind.clone();
    let path_move = pending.path.clone();

    let body = col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(
            text(format!(
                "New files for {} will be saved in {dest_label}.",
                pending.label
            ))
            .font(font(13.0, 540.0))
            .color(t.text)
            .wrap()
            .w_full(),
        )
        .child(
            text("Choose whether to move existing files into the new folder or leave them where they are.")
                .font(font(12.0, 420.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "sf-mv-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.pending_folder_change = None),
                )
                .child(
                    pill_button(t, "sf-mv-leave", "Leave Existing", None, false).on_press(
                        move |s: &mut AppState| {
                            s.set_deep.folder_busy = true;
                            if let Some(b) = s.backend.clone() {
                                b.set_save_folder(kind_leave.clone(), path_leave.clone(), false);
                            } else {
                                s.set_deep.pending_folder_change = None;
                            }
                        },
                    ),
                )
                .child(
                    pill_button(
                        t,
                        "sf-mv-move",
                        if s.set_deep.folder_busy {
                            "Moving…"
                        } else {
                            "Move Files"
                        },
                        Some(&icons::FOLDER),
                        true,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.set_deep.folder_busy = true;
                        if let Some(b) = s.backend.clone() {
                            b.set_save_folder(kind_move.clone(), path_move.clone(), true);
                        } else {
                            s.set_deep.pending_folder_change = None;
                        }
                    }),
                ),
        );

    modal_shell(
        t,
        "folder-move-confirm",
        "Move Existing Files?",
        ((w - 64.0).min(520.0), (h - 64.0).min(260.0)),
        |s, _| s.set_deep.pending_folder_change = None,
        body,
    )
}

fn restore_confirm_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let path = s
        .set_deep
        .inspected_backup
        .as_ref()
        .map(|i| {
            if i.file_path.is_empty() {
                i.file_name.clone()
            } else {
                i.file_path.clone()
            }
        })
        .unwrap_or_else(|| s.set_deep.restore_path_input.text.trim().to_string());
    let path_safe = path.clone();
    let path_det = path.clone();

    let body = col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(
            text("Stage sanitized restore for next restart?")
                .font(font(13.5, 600.0))
                .color(t.text),
        )
        .child(
            row()
                .w_full()
                .padding(11.0)
                .radius(9.0)
                .fill(t.amber_wash)
                .border(1.0, t.amber.alpha(0.45))
                .child(
                    text("Restore sanitizer strips machine-specific paths, stale tokens, and paired remote bindings before applying atomically on next launch. Your current data is preserved for rollback.")
                        .font(font(12.0, 450.0).lh(17.5))
                        .color(t.amber_text)
                        .wrap()
                        .w_full(),
                ),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "rest-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.restore_confirm_open = false),
                )
                .child(
                    pill_button(t, "rest-detailed", "Stage Detailed", None, false).on_press(
                        move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.stage_restore(path_det.clone());
                            } else {
                                s.set_deep.restore_confirm_open = false;
                            }
                        },
                    ),
                )
                .child(
                    pill_button(t, "rest-stage", "Stage Sanitized Restore", Some(&icons::REFRESH), true)
                        .on_press(move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.stage_backup_restore(path_safe.clone());
                            } else {
                                s.set_deep.restore_confirm_open = false;
                            }
                        }),
                ),
        );

    modal_shell(
        t,
        "restore-confirm-modal",
        "Confirm Backup Restore",
        ((w - 64.0).min(540.0), (h - 64.0).min(290.0)),
        |s, _| s.set_deep.restore_confirm_open = false,
        body,
    )
}

fn reset_settings_confirm_modal(t: &Theme, [w, h]: [f32; 2]) -> El {
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            text("Theme, hotkeys, speech engine defaults, and overlay preferences will return to factory defaults. History, Meetings, and Walkthroughs stay untouched.")
                .font(font(13.0, 440.0).lh(19.0))
                .color(t.body)
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "rst-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.reset_settings_confirm_open = false),
                )
                .child(
                    danger_button(t, "rst-go", "Reset All Settings", Some(&icons::REFRESH))
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            if let Some(b) = s.backend.clone() {
                                b.reset_settings();
                            } else {
                                s.set_deep.reset_settings_confirm_open = false;
                                s.toast("Settings restored to defaults", ToastTone::Success, tx);
                            }
                        }),
                ),
        );

    modal_shell(
        t,
        "reset-settings-confirm",
        "Reset All Settings to Defaults?",
        ((w - 64.0).min(500.0), (h - 64.0).min(240.0)),
        |s, _| s.set_deep.reset_settings_confirm_open = false,
        body,
    )
}

// =============================================================================
// Helpers
// =============================================================================

fn agent_label(id: &str) -> &'static str {
    match id {
        "claude_code" => "Claude Code",
        "codex" => "Codex",
        "opencode_cli" => "OpenCode",
        "remote_host" => "Paired host",
        _ => "Coding agent",
    }
}

fn describe_action(a: &Action) -> String {
    match a.kind {
        ActionKind::InstalledAgent => {
            let who = agent_label(&a.param_str("agent"));
            if a.param_str("mode") == "ask" {
                format!("Ask {who} for a quick answer")
            } else {
                format!("Start a session with {who}")
            }
        }
        ActionKind::RunProgram => {
            let prog = a.param_str("program");
            if prog.is_empty() {
                "Choose a program to run".to_string()
            } else {
                prog
            }
        }
        ActionKind::OpenUrl => {
            let tpl = a.param_str("template");
            if tpl.is_empty() {
                "Open a web or chat link".to_string()
            } else {
                format!("Open {tpl}")
            }
        }
        ActionKind::Webhook => {
            let url = a.param_str("url");
            if url.is_empty() {
                "Send signed webhook request".to_string()
            } else {
                format!("POST {url}")
            }
        }
        ActionKind::CopyOnly => "Copy formatted words to clipboard".to_string(),
        ActionKind::ClaudeChannel => "Send words to a listening Claude Code session".to_string(),
        ActionKind::Scripts => "Broadcast to scripts (unavailable)".to_string(),
    }
}

#[must_use]
pub fn fmt_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Convenience helper used by `pages/settings.rs` to show storage tab selector.
#[must_use]
pub fn storage_tab_strip(s: &AppState, t: &Theme) -> El {
    let tab = s.set_deep.storage_tab;
    row()
        .w_full()
        .gap(8.0)
        .child(
            pill_button(
                t,
                "st-tab-bk",
                "Storage, Folders & Backups",
                Some(&icons::HARD_DRIVE),
                tab == StorageTab::StorageBackups,
            )
            .on_press(|s: &mut AppState| {
                s.set_deep.storage_tab = StorageTab::StorageBackups;
                if let Some(b) = s.backend.clone() {
                    b.refresh_save_folders();
                    b.refresh_backup_deep();
                }
            }),
        )
        .child(
            pill_button(
                t,
                "st-tab-upd",
                "Updates & Runtime Components",
                Some(&icons::DOWNLOAD),
                tab == StorageTab::UpdatesRuntime,
            )
            .on_press(|s: &mut AppState| {
                s.set_deep.storage_tab = StorageTab::UpdatesRuntime;
                if let Some(b) = s.backend.clone() {
                    b.refresh_components();
                }
            }),
        )
}
