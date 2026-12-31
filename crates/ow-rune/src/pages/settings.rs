//! The bigger editors inside Settings: words, snippets, tones, rules, profiles, models, keys and
//! endpoints. `settings_window` frames them and `settings_pages` says which page each is on.

use crate::icons;
use crate::pages::settings_kit::Kit;
pub use crate::pages::settings_window::{open_page, reveal_open_page};
use crate::state::AppState;
use crate::state_settings::BindingHotkeyModalState;
use crate::theme::{Theme, font};
use crate::widgets::{
    badge, card, danger_button, icon_button, pill_button, section_label, single_line_input,
};
use ow_ai::text::profiles::CleanupProfile;
use ow_ai::text::transforms::TextTransform;
use ow_app::controller::{AutomationActionItem, UiAppStyleRuleInput};
use ow_platform::hotkeys::ConflictKind;
use rune::{El, TextEdit, col, row, text};

/// Something of the user's that a shortcut can start.
#[derive(Clone, Copy)]
pub enum Bound<'a> {
    Profile(&'a CleanupProfile),
    Transform(&'a TextTransform),
    Action(&'a AutomationActionItem),
}

/// The shortcut field of a profile, transform or action.
#[must_use]
pub fn binding_shortcut(kit: &Kit, item: Bound) -> El {
    let (kind, word, id, name, keys) = match item {
        Bound::Profile(p) => (
            ConflictKind::Profile,
            "prof",
            &p.id,
            &p.name,
            p.hotkey.as_str(),
        ),
        Bound::Transform(x) => (
            ConflictKind::Transform,
            "tr",
            &x.id,
            &x.name,
            x.hotkey.as_str(),
        ),
        Bound::Action(a) => (
            ConflictKind::Action,
            "act",
            &a.id,
            &a.name,
            a.hotkey.as_deref().unwrap_or_default(),
        ),
    };
    let (id, label, now) = (id.clone(), name.clone(), keys.to_owned());
    kit.shortcut_field(format!("bind-btn-{word}-{id}"), name, keys)
        .on_press(move |s: &mut AppState| {
            if let Some(b) = s.backend.clone() {
                b.set_hotkey_capture(true);
            }
            s.set_deep.binding_hotkey_modal = Some(BindingHotkeyModalState {
                kind,
                id: id.clone(),
                label: label.clone(),
                input: TextEdit::new(&now),
                error: None,
                saving: false,
            });
        })
}

#[must_use]
pub fn app_styles_tab_view(s: &AppState, t: &Theme) -> El {
    let mut c = card(t)
        .gap(10.0)
        .child(section_label(t, "A tone for one app"))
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
                .center_y()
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

/// The text model servers people added, and the fields that add one.
#[must_use]
pub fn text_endpoints_card(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let deep = &s.set_deep;
    let mut tile = kit
        .tile(
            &icons::SERVER,
            "Your own endpoints",
            "Add a model server on this computer or any address that speaks the OpenAI chat API.",
        )
        .side(kit.button(
            "set-detect-llm",
            if deep.detecting_text_servers {
                "Looking…"
            } else {
                "Find local servers"
            },
            |s, _| {
                if let Some(b) = s.backend.clone() {
                    s.set_deep.detecting_text_servers = true;
                    b.detect_local_text_servers();
                }
            },
        ));
    if !deep.detected_text_servers.is_empty() {
        let mut found = row().w_full().gap(8.0).flex_wrap();
        for (name, url) in &deep.detected_text_servers {
            let (name, url) = (name.clone(), url.clone());
            found = found.child(kit.button(
                format!("det-srv-{name}"),
                format!("Use {name}"),
                move |s, _| {
                    s.set_deep.text_ep_name = TextEdit::new(&name);
                    s.set_deep.text_ep_url = TextEdit::new(&url);
                },
            ));
        }
        tile = tile.below(found);
    }
    for endpoint in &deep.text_endpoints {
        let id = endpoint.id.clone();
        tile = tile.below(
            row()
                .key(format!("set-tep-{}", endpoint.id))
                .w_full()
                .px(12.0)
                .py(8.0)
                .gap(8.0)
                .center_y()
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text(endpoint.name.clone())
                                .font(font(13.0, 600.0).lh(18.0))
                                .color(t.text),
                        )
                        .child(kit.note(endpoint.base_url.clone())),
                )
                .children(
                    endpoint
                        .in_use
                        .then(|| badge("In use", t.green_text, t.green_wash)),
                )
                .child(if endpoint.builtin {
                    badge("Built in", t.muted, t.border)
                } else {
                    icon_button(
                        t,
                        format!("set-tep-del-{}", endpoint.id),
                        format!("Delete {}", endpoint.name),
                        &icons::TRASH,
                        t.red_text,
                        28.0,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.delete_text_endpoint(id.clone());
                        }
                    })
                }),
        );
    }
    tile.below(
        row()
            .center_y()
            .w_full()
            .gap(8.0)
            .child(
                single_line_input(
                    t,
                    "set-tep-name",
                    "Name, e.g. LM Studio",
                    &deep.text_ep_name,
                    |s| &mut s.set_deep.text_ep_name,
                )
                .flex_basis(0.0)
                .grow(1.0)
                .min_w(0.0),
            )
            .child(
                single_line_input(
                    t,
                    "set-tep-url",
                    "http://127.0.0.1:1234/v1",
                    &deep.text_ep_url,
                    |s| &mut s.set_deep.text_ep_url,
                )
                .flex_basis(0.0)
                .grow(1.6)
                .min_w(0.0),
            )
            .child(
                kit.button("set-tep-add", "Add endpoint", |s, _| {
                    let name = s.set_deep.text_ep_name.text.trim().to_owned();
                    let base_url = s.set_deep.text_ep_url.text.trim().to_owned();
                    let api_key_env = s.set_deep.text_ep_key_env.text.trim().to_owned();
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
                })
                .h(36.0),
            ),
    )
    .el()
}

/// This version and where its files are.
#[must_use]
pub fn about(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let app = &s.set_deep.app_info;
    let copied = |key: &str| s.copied_key.as_ref().is_some_and(|(k, _)| k == key);
    let report = app.report_text();
    let mut tile = kit
        .tile(
            &icons::HARD_DRIVE,
            format!("{} {}", app.info.name, app.info.version),
            format!("{} ({})", app.info.platform, app.arch),
        )
        .side(kit.button(
            "about-copy-diag",
            if copied("app-info-diag") {
                "Copied"
            } else {
                "Copy diagnostics"
            },
            move |s, tx| s.copy_text("app-info-diag", report.clone(), tx),
        ));
    let Some(paths) = &app.paths else {
        return tile
            .below(kit.note("Folders appear here once the app has started."))
            .el();
    };
    for (key, label, folder) in [
        ("data", "Data folder", &paths.data_dir),
        ("config", "Config folder", &paths.config_dir),
        ("logs", "Logs folder", &paths.log_dir),
        ("backups", "Backups folder", &paths.backups_dir),
        ("models", "Models folder", &paths.models_dir),
        ("runtimes", "Engines folder", &paths.runtimes_dir),
    ] {
        let id = format!("app-path-{key}");
        let folder = folder.display().to_string();
        tile = tile.below(
            row()
                .key(format!("app-info-path-{key}"))
                .w_full()
                .gap(10.0)
                .center_y()
                .child(
                    text(label)
                        .font(font(13.0, 600.0).lh(18.0))
                        .color(t.text)
                        .w(130.0),
                )
                .child(
                    text(folder.clone())
                        .font(font(12.0, 420.0).lh(17.0))
                        .color(t.muted)
                        .selectable(true)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    kit.button(
                        format!("copy-app-path-{key}"),
                        if copied(&id) { "Copied" } else { "Copy path" },
                        move |s, tx| s.copy_text(id.clone(), folder.clone(), tx),
                    )
                    .h(28.0),
                ),
        );
    }
    tile.el()
}

/// The app's logs, and putting its settings back.
#[must_use]
pub fn logs_and_reset(kit: &Kit) -> [El; 2] {
    [
        kit.tile(
            &icons::FILE_TEXT,
            "Logs",
            "Review them before you share them: names, paths and words you said can be taken out.",
        )
        .below(
            row()
                .w_full()
                .gap(8.0)
                .flex_wrap()
                .child(
                    kit.button("set-review-logs", "Review & redact logs…", |s, _| {
                        if let Some(b) = s.backend.clone() {
                            b.begin_log_review(true);
                        } else {
                            s.log_review = Some(crate::pages::extra_modals::sample_log_review());
                        }
                    }),
                )
                .child(kit.button("set-open-logs", "Open logs folder", |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.open_logs_folder();
                    }
                }))
                .child(kit.button("set-reveal-log", "Show last export", |s, _| {
                    let exported = s.set_deep.last_exported_log_path.clone();
                    if let Some(b) = s.backend.clone() {
                        b.reveal_log_export(exported);
                    }
                })),
        )
        .el(),
        kit.tile(
            &icons::REFRESH,
            "Reset all settings to defaults",
            "Your history, meetings, and walkthroughs stay as they are.",
        )
        .side(
            danger_button(kit.t, "set-reset-all", "Reset settings…", None)
                .on_press(|s: &mut AppState| s.set_deep.reset_settings_confirm_open = true),
        )
        .el(),
    ]
}

/// What the running app reports about itself, for developer mode.
#[must_use]
pub fn diagnostics_card(kit: &Kit) -> Option<El> {
    let d = kit.s.diagnostics.as_ref()?;
    let mut tile = kit.tile(
        &icons::CPU,
        "Runtime diagnostics",
        format!(
            "Version {} ({}), {}",
            d.version,
            d.platform,
            if d.packaged {
                "installed"
            } else {
                "not packaged"
            }
        ),
    );
    let mut lines = vec![
        format!("Data folder: {}", d.data_root),
        format!(
            "Database: {} MB ({}, schema v{})",
            d.db_size_mb,
            if d.database_open { "open" } else { "closed" },
            d.schema_version
        ),
        format!(
            "Credential manager: {} ({})",
            d.credential_backend,
            if d.credential_available {
                "ready"
            } else {
                "unavailable"
            }
        ),
        format!(
            "Changes waiting for a restart: {}",
            d.staged_restarts_pending
        ),
    ];
    if !d.installed_components.is_empty() {
        lines.push(format!("Engines: {}", d.installed_components.join(", ")));
    }
    if !d.bootstrap_warnings.is_empty() {
        lines.push(format!("Warnings: {}", d.bootstrap_warnings.join(" · ")));
    }
    for line in lines {
        tile = tile.below(kit.note(line));
    }
    Some(tile.el())
}
