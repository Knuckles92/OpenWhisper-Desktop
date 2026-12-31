//! The bigger editors inside Settings: words, snippets, tones, rules, profiles, models, keys and
//! endpoints. `settings_window` frames them and `settings_pages` says which page each is on.

use crate::app_models::ProfileEditorState;
use crate::icons;
use crate::pages::extra_modals::edit_profile_state;
use crate::pages::settings_kit::Kit;
pub use crate::pages::settings_window::open_page;
use crate::state::AppState;
use crate::state_settings::{BindingHotkeyModalState, ProfileTrialState};
use crate::theme::{Theme, font};
use crate::widgets::{
    badge, card, danger_button, divider, icon_button, pill_button, search_field, section_label,
    single_line_input, switch,
};
use ow_ai::text::profiles::CleanupProfile;
use ow_ai::text::transforms::TextTransform;
use ow_app::controller::{
    AutomationActionItem, UiAppSettingsPatch, UiAppStyleRuleInput, UiCleanupRuleInput,
    UiDictionaryEntryInput, UiSnippetEntryInput,
};
use ow_platform::hotkeys::ConflictKind;
use rune::{El, TextEdit, Tx, col, el, icon, row, text};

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
pub fn custom_speech_models_card(s: &AppState, t: &Theme) -> El {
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

#[must_use]
pub fn text_endpoints_card(s: &AppState, t: &Theme) -> El {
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

    ep_card
}

#[must_use]
pub fn profiles_manager_card(s: &AppState, t: &Theme) -> El {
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

#[must_use]
pub fn dictionary_tab_view(s: &AppState, t: &Theme) -> El {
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

    c
}

#[must_use]
pub fn snippets_tab_view(s: &AppState, t: &Theme) -> El {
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

#[must_use]
pub fn cleanup_rules_tab_view(s: &AppState, t: &Theme) -> El {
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

#[must_use]
pub fn remote_roles(s: &AppState, t: &Theme) -> El {
    let host_enabled = s
        .remote_status
        .as_ref()
        .is_some_and(|r| r.host_mode_enabled);
    let role_client = !host_enabled || s.settings.remote_paired_host.is_some();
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
        })
}

#[must_use]
pub fn about_diagnostics_card(s: &AppState, t: &Theme) -> El {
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

#[must_use]
pub fn components_manager_card(s: &AppState, t: &Theme) -> El {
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

#[must_use]
pub fn speech_models_card(s: &AppState, t: &Theme) -> El {
    let mut models_card = card(t).gap(8.0).child(section_label(t, "Speech models"));

    for m in &s.models {
        let mid = m.id.clone();
        let backend = m.backend.clone();
        let active = m.active || m.id == s.settings.selected_model_id;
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
    models_card
}

#[must_use]
pub fn api_keys_card(s: &AppState, t: &Theme) -> El {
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
        .child(single_line_input(
            t,
            "set-apikey-base",
            "Optional custom base URL for Verify Key (e.g. http://127.0.0.1:11434/v1)…",
            &s.set_deep.api_key_base_url,
            |s| &mut s.set_deep.api_key_base_url,
        ))
}

/// What the running app says about itself, for developers.
#[must_use]
pub fn diagnostics_card(s: &AppState, t: &Theme) -> El {
    let Some(d) = &s.diagnostics else {
        return el();
    };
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
    diag
}
