//! The lists people build up in Settings: words, snippets, learned rules, profiles, transforms,
//! actions, hooks and plugins, and who may connect over MCP.

use crate::app_models::ProfileEditorState;
use crate::icons;
use crate::pages::extra_modals::edit_profile_state;
use crate::pages::quick_record::{profile_icon, profile_summary};
use crate::pages::settings::{Bound, binding_shortcut};
use crate::pages::settings_automate::{agent_label, describe_action};
use crate::pages::settings_kit::Kit;
use crate::pages::settings_pages::{save, text_box};
use crate::state::{AppState, SettingsPage, ToastTone};
use crate::state_settings::{
    ActionEditModalState, HookEditorState, McpClientFormat, ProfileTrialState, ProgramPickTarget,
    plugin_option_drafts,
};
use crate::theme::{Theme, blend, font, profile_tint};
use crate::widgets::{
    badge, danger_button, icon_button, link_button, pill_button, search_field, single_line_input,
    small_switch, switch,
};
use ow_ai::text::transforms::{TextTransform, starter_transforms};
use ow_app::controller::{
    UiAppSettingsPatch, UiCleanupRule, UiCleanupRuleInput, UiDictionaryEntryInput, UiSnippetEntry,
    UiSnippetEntryInput,
};
use ow_app::controller_hooks::{HookItem, HookKind};
use ow_app::controller_plugins::PluginChange;
use ow_automation::actions::{Action, ActionKind, ActionShaping};
use ow_automation::hooks::models::{FilterKind, FilterStage};
use ow_automation::mcp::setup::McpSetupKind;
use rune::{Color, Cursor, El, Icon, ScrollSpec, TextEdit, Tx, col, el, icon, row, text};
use serde_json::json;
use std::collections::BTreeMap;

// -----------------------------------------------------------------------------
// Pieces the lists share
// -----------------------------------------------------------------------------

/// The dashed box a list shows while it has nothing in it.
fn nothing_yet(kit: &Kit, title: &str, words: &str) -> El {
    col()
        .w_full()
        .px(16.0)
        .py(14.0)
        .gap(3.0)
        .items_center()
        .radius(9.0)
        .fill(blend(kit.t.bg, kit.t.surface, 0.35))
        .border(1.0, kit.t.border_strong)
        .border_dash(4.0, 3.0)
        .child(
            text(title.to_owned())
                .font(font(13.0, 600.0).lh(18.0))
                .color(kit.t.text),
        )
        .child(
            text(words.to_owned())
                .font(font(12.0, 420.0).lh(17.0))
                .color(kit.t.muted)
                .wrap(),
        )
}

/// One saved thing: its name and badges over what it does, with its controls at the right.
fn entry(
    kit: &Kit,
    key: String,
    name: &str,
    on: bool,
    badges: Vec<El>,
    detail: &str,
    controls: Vec<El>,
) -> El {
    let t = kit.t;
    row()
        .key(key)
        .w_full()
        .px(12.0)
        .py(9.0)
        .gap(10.0)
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
                    row()
                        .w_full()
                        .gap(7.0)
                        .center_y()
                        .child(
                            text(name.to_owned())
                                .font(font(13.0, 600.0).lh(18.0))
                                .color(if on { t.text } else { t.faint })
                                .truncate()
                                .min_w(0.0),
                        )
                        .children(badges),
                )
                .children((!detail.is_empty()).then(|| {
                    text(detail.to_owned())
                        .font(font(12.0, 420.0).lh(16.0))
                        .color(t.muted)
                        .truncate()
                        .w_full()
                })),
        )
        .child(row().gap(8.0).center_y().shrink_by(0.0).children(controls))
}

fn remove(
    t: &Theme,
    key: String,
    name: &str,
    run: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    icon_button(
        t,
        key,
        format!("Delete {name}"),
        &icons::TRASH,
        t.red_text,
        28.0,
    )
    .on_press(run)
}

/// How something last went, in green or red.
fn outcome(t: &Theme, ok: bool, words: String) -> El {
    if ok {
        badge(words, t.green_text, t.green_wash)
    } else {
        badge(words, t.red_text, t.red_wash)
    }
}

/// How many are saved of how many fit, in the corner of a list.
fn tally(t: &Theme, have: usize, most: usize) -> El {
    badge(format!("{have} / {most}"), t.accent_soft, t.tint)
}

/// The names at the left of an editor that shows one thing at a time.
fn names<'a>(
    t: &Theme,
    key: &str,
    items: impl Iterator<Item = (&'a str, &'a str)>,
    chosen: Option<&str>,
    open: impl Fn(&mut AppState, &str) + Copy + 'static,
) -> El {
    let mut list = col()
        .key(format!("{key}-names"))
        .role("listbox")
        .w_full()
        .h(230.0)
        .padding(6.0)
        .gap(2.0)
        .scroll(ScrollSpec::default())
        .radius(10.0)
        .fill(t.surface)
        .border(1.0, t.border);
    for (id, name) in items {
        let on = chosen == Some(id);
        let pick = id.to_owned();
        list = list.child(
            row()
                .key(format!("{key}-{id}"))
                .role("option")
                .label(name.to_owned())
                .a11y_selected(on)
                .focusable(true)
                .cursor(Cursor::Pointer)
                .w_full()
                .h(34.0)
                .shrink_by(0.0)
                .px(11.0)
                .center_y()
                .radius(6.0)
                .fill(if on { t.tint } else { Color::TRANSPARENT })
                .hover_fill(if on { t.tint } else { t.hover })
                .focus_ring(2.0, -1.0, t.focus_ring_color())
                .on_press(move |s: &mut AppState| open(s, &pick))
                .child(
                    text(name.to_owned())
                        .font(font(13.0, 480.0).lh(18.0))
                        .color(if on { t.accent_soft } else { t.text })
                        .truncate()
                        .min_w(0.0)
                        .a11y_hidden(),
                ),
        );
    }
    list
}

/// Names on the left and the chosen one's fields on the right, stacked when there is no room.
fn beside(kit: &Kit, left: El, right: El) -> El {
    if kit.wide {
        row()
            .w_full()
            .gap(14.0)
            .child(left.w(212.0).shrink_by(0.0))
            .child(right.grow(1.0).min_w(0.0))
    } else {
        col().w_full().gap(12.0).child(left).child(right)
    }
}

/// The first few words of a longer text, for a list that needs a name.
fn short_name(words: &str) -> String {
    words
        .trim()
        .chars()
        .take(48)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

// -----------------------------------------------------------------------------
// Dictionary
// -----------------------------------------------------------------------------

fn add_word(s: &mut AppState) {
    let word = s.dict_replace_input.text.trim().to_owned();
    let spoken = s.dict_phrase_input.text.trim().to_owned();
    let notes = s.set_deep.dict_notes_input.text.trim().to_owned();
    if word.is_empty() {
        return;
    }
    if let Some(b) = s.backend.clone() {
        b.upsert_dictionary(UiDictionaryEntryInput {
            id: None,
            phrase: if spoken.is_empty() {
                word.to_lowercase()
            } else {
                spoken
            },
            replacement: word,
            case_sensitive: false,
            notes: (!notes.is_empty()).then_some(notes),
        });
        s.set_deep.dict_notes_input = TextEdit::new("");
    }
}

#[must_use]
pub fn words(kit: &Kit) -> [El; 2] {
    let (s, t) = (kit.s, kit.t);
    let ready = !s.dict_replace_input.text.trim().is_empty();
    let add = kit
        .tile(
            &icons::PLUS,
            "Add a word",
            "A name or term, and what it sounds like when dictation gets it wrong.",
        )
        .below(single_line_input(
            t,
            "dict-replace",
            "Word or name",
            &s.dict_replace_input,
            |s| &mut s.dict_replace_input,
        ))
        .below(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "dict-phrase",
                        "Sounds like (optional)",
                        &s.dict_phrase_input,
                        |s| &mut s.dict_phrase_input,
                    )
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(
                    single_line_input(
                        t,
                        "dict-notes",
                        "Note (optional)",
                        &s.set_deep.dict_notes_input,
                        |s| &mut s.set_deep.dict_notes_input,
                    )
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(
                    pill_button(t, "dict-add", "Add", None, ready)
                        .h(36.0)
                        .on_press(|s: &mut AppState| add_word(s)),
                ),
        )
        .el();

    let mut yours = kit
        .tile(
            &icons::BOOK,
            "Your words",
            "Starred words come first when an engine takes only a few hints.",
        )
        .side(tally(t, s.dictionary.len(), 500));
    if s.dictionary.is_empty() {
        yours = yours.below(nothing_yet(
            kit,
            "No words yet",
            "Add names, product terms, or anything dictation tends to get wrong.",
        ));
        return [add, yours.el()];
    }
    yours = yours.below(search_field(
        t,
        "dict-search",
        "Find a word",
        &s.set_deep.dict_search,
        |s| &mut s.set_deep.dict_search,
        Some(|s, _| s.set_deep.dict_search = TextEdit::new("")),
    ));
    let wanted = s.set_deep.dict_search.text.trim().to_lowercase();
    let mut list = col().w_full().gap(6.0);
    for word in s.dictionary.iter().filter(|word| {
        [&word.phrase, &word.replacement]
            .into_iter()
            .chain(word.notes.as_ref())
            .any(|field| field.to_lowercase().contains(&wanted))
    }) {
        let star = word.id.clone();
        let gone = word.id.clone();
        let undo = word.id.clone();
        let starred = word.starred;
        let mut detail = if word.phrase.eq_ignore_ascii_case(&word.replacement) {
            String::new()
        } else {
            format!("Sounds like “{}”", word.phrase)
        };
        if let Some(notes) = &word.notes {
            if !detail.is_empty() {
                detail.push_str(" · ");
            }
            detail.push_str(notes);
        }
        let mut controls = Vec::new();
        if word.learned {
            controls.push(
                kit.button(format!("dict-undo-{}", word.id), "Undo", move |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.undo_dictionary_correction(undo.clone());
                    }
                }),
            );
        }
        controls.push(
            icon_button(
                t,
                format!("dict-star-{}", word.id),
                format!(
                    "{} {}",
                    if starred { "Unstar" } else { "Star" },
                    word.replacement
                ),
                &icons::STAR,
                if starred { t.amber } else { t.muted },
                28.0,
            )
            .on_press(move |s: &mut AppState| {
                if let Some(b) = s.backend.clone() {
                    b.set_dictionary_starred(star.clone(), !starred);
                }
            }),
        );
        controls.push(remove(
            t,
            format!("dict-del-{}", word.id),
            &word.replacement,
            move |s, _| {
                if let Some(b) = s.backend.clone() {
                    b.delete_dictionary(gone.clone());
                }
            },
        ));
        list = list.child(entry(
            kit,
            format!("dict-{}", word.id),
            &word.replacement,
            true,
            word.learned
                .then(|| badge("Learned", t.purple_text, t.purple_wash))
                .into_iter()
                .collect(),
            &detail,
            controls,
        ));
    }
    [add, yours.below(list).el()]
}

// -----------------------------------------------------------------------------
// Snippets
// -----------------------------------------------------------------------------

const SNIPPET_STARTS: [(&str, &str); 3] = [
    ("my email address", "you@example.com"),
    ("my calendar link", "https://"),
    ("my sign-off", "Best,\n"),
];

const VARIABLES: [(&str, &str); 7] = [
    ("date", "Today's date"),
    ("time", "Current time"),
    ("datetime", "Date and time"),
    ("weekday", "Day of the week"),
    ("tomorrow", "Tomorrow's date"),
    ("app_name", "Focused app or site"),
    ("clipboard", "Clipboard text"),
];

/// Puts a saved snippet, or a new one, into the fields.
pub fn open_snippet(s: &mut AppState, snippet: Option<&UiSnippetEntry>) {
    let deep = &mut s.set_deep;
    deep.snippet_editing_id = snippet.map(|x| x.id.clone());
    deep.snippet_formatted = snippet.is_some_and(|x| x.formatted);
    deep.snippet_clipboard = snippet.is_some_and(|x| x.allow_clipboard);
    deep.snippet_enabled = snippet.is_none_or(|x| x.enabled);
    s.snippet_trigger_input = TextEdit::new(snippet.map_or("", |x| &x.trigger));
    s.snippet_expand_input = TextEdit::new(snippet.map_or("", |x| &x.expansion));
}

fn open_snippet_id(s: &mut AppState, id: &str) {
    let found = s.snippets.iter().find(|x| x.id == id).cloned();
    open_snippet(s, found.as_ref());
}

/// A name nobody uses yet: `base`, then `base 2`, `base 3` and so on.
fn free_name<'a>(base: &str, taken: impl Iterator<Item = &'a str> + Clone) -> String {
    (2..)
        .map(|n| format!("{base} {n}"))
        .find(|name| !taken.clone().any(|other| other.eq_ignore_ascii_case(name)))
        .unwrap_or_else(|| base.to_owned())
}

fn save_snippet(s: &mut AppState, tx: &mut Tx) {
    let trigger = s.snippet_trigger_input.text.trim().to_owned();
    let expansion = s.snippet_expand_input.text.clone();
    if trigger.is_empty() || expansion.trim().is_empty() {
        s.toast(
            "Enter both a trigger phrase and the text to insert.",
            ToastTone::Warning,
            tx,
        );
        return;
    }
    let id = s.set_deep.snippet_editing_id.clone();
    let category = s
        .snippets
        .iter()
        .find(|x| Some(&x.id) == id.as_ref())
        .map_or_else(|| "General".to_owned(), |x| x.category.clone());
    if let Some(b) = s.backend.clone() {
        b.upsert_snippet(UiSnippetEntryInput {
            allow_clipboard: s.set_deep.snippet_clipboard && expansion.contains("{{clipboard}}"),
            formatted: s.set_deep.snippet_formatted,
            id,
            trigger,
            expansion,
            category,
            enabled: s.set_deep.snippet_enabled,
        });
    }
}

#[must_use]
pub fn snippets(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let chosen = s.set_deep.snippet_editing_id.as_deref();
    let left = if s.snippets.is_empty() {
        let mut starts = col()
            .w_full()
            .min_h(230.0)
            .padding(12.0)
            .gap(8.0)
            .radius(10.0)
            .border(1.0, t.border_strong)
            .border_dash(4.0, 3.0)
            .child(
                text("No snippets yet")
                    .font(font(13.0, 600.0).lh(18.0))
                    .color(t.text),
            )
            .child(kit.note("Start with one of these, or add your own."));
        for (trigger, words) in SNIPPET_STARTS {
            starts = starts.child(
                kit.button(format!("snip-start-{trigger}"), trigger, move |s, _| {
                    s.snippet_trigger_input = TextEdit::new(trigger);
                    s.snippet_expand_input = TextEdit::new(words);
                })
                .w_full(),
            );
        }
        starts
    } else {
        names(
            t,
            "snip",
            s.snippets
                .iter()
                .map(|x| (x.id.as_str(), x.trigger.as_str())),
            chosen,
            open_snippet_id,
        )
    };
    let left = col()
        .gap(8.0)
        .child(left)
        .child(
            pill_button(t, "snip-new", "New snippet", None, true)
                .w_full()
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    open_snippet(s, None);
                    tx.focus_when_shown_and_reveal("snip-trig", true);
                }),
        )
        .children(chosen.map(|id| {
            let gone = id.to_owned();
            row()
                .w_full()
                .gap(8.0)
                .child(
                    kit.button("snip-copy", "Duplicate", |s, _| {
                        let name = free_name(
                            s.snippet_trigger_input.text.trim(),
                            s.snippets.iter().map(|x| x.trigger.as_str()),
                        );
                        s.set_deep.snippet_editing_id = None;
                        s.snippet_trigger_input = TextEdit::new(name);
                    })
                    .grow(1.0),
                )
                .child(
                    kit.button("snip-del", "Delete", move |s, _| {
                        if let Some(b) = s.backend.clone() {
                            b.delete_snippet(gone.clone());
                            open_snippet(s, None);
                        }
                    })
                    .grow(1.0),
                )
        }));

    let trigger = s.snippet_trigger_input.text.trim();
    let words = &s.snippet_expand_input.text;
    let mut variables: Vec<(String, String)> = VARIABLES
        .iter()
        .map(|(id, name)| ((*id).to_owned(), (*name).to_owned()))
        .collect();
    variables.extend(
        s.snippets
            .iter()
            .filter(|x| chosen != Some(&x.id) && x.enabled && !x.expansion.contains("{{"))
            .map(|x| (format!("snippet:{}", x.trigger), x.trigger.clone())),
    );
    variables.insert(0, (String::new(), "Insert variable".to_owned()));
    let taken = s
        .snippets
        .iter()
        .any(|x| chosen != Some(&x.id) && x.trigger.eq_ignore_ascii_case(trigger));
    let hint = if taken {
        format!("Another snippet already uses “{trigger}”.")
    } else if trigger.is_empty() {
        "Say the trigger on its own or inside a sentence.".to_owned()
    } else if words.trim().is_empty() {
        format!("Add the text to insert when you say “{trigger}”.")
    } else if words.contains("{{") {
        format!("Say “{trigger}” to fill in variables when you dictate.")
    } else {
        format!(
            "Say “{trigger}” to insert {} characters.",
            words.chars().count()
        )
    };
    let line = |key: &'static str,
                name: &'static str,
                detail: &'static str,
                on: bool,
                flip: fn(&mut AppState)| {
        row()
            .w_full()
            .gap(12.0)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(text(name).font(font(13.0, 600.0).lh(17.0)).color(t.text))
                    .child(kit.note(detail)),
            )
            .child(switch(t, key, name, on, move |s, _| flip(s)))
    };
    let right = col()
        .gap(10.0)
        .child(kit.field(
            "Trigger phrase",
            single_line_input(
                t,
                "snip-trig",
                "e.g. my calendar link",
                &s.snippet_trigger_input,
                |s| &mut s.snippet_trigger_input,
            ),
        ))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .justify_between()
                .child(
                    text("Text to insert")
                        .font(font(12.0, 600.0).lh(16.0))
                        .color(t.body),
                )
                .child(
                    kit.choice_of("snip-variable", "Insert variable", variables, "", true, |s, id| {
                        if !id.is_empty() {
                            s.snippet_expand_input.insert(&format!("{{{{{id}}}}}"));
                        }
                    })
                    .w(170.0),
                ),
        )
        .child(text_box(
            t,
            "snip-exp",
            "Text to insert",
            "The address, link, or sign-off to type for you…",
            &s.snippet_expand_input,
            150.0,
            |s| &mut s.snippet_expand_input,
        ))
        .children(words.contains("{{clipboard}}").then(|| {
            line(
                "snip-clipboard",
                "Allow clipboard text in this snippet",
                "Only for your own dictation. Inserted text can appear in history, connected tools and backups. Leave off to keep the placeholder.",
                s.set_deep.snippet_clipboard,
                |s| s.set_deep.snippet_clipboard = !s.set_deep.snippet_clipboard,
            )
        }))
        .child(line(
            "snip-format",
            "Keep formatting",
            "Write **bold**, *italic*, [links](https://…) and - lists. Apps that take rich text paste them formatted; others get plain text.",
            s.set_deep.snippet_formatted,
            |s| s.set_deep.snippet_formatted = !s.set_deep.snippet_formatted,
        ))
        .children(chosen.is_some().then(|| {
            line(
                "snip-enabled",
                "Use this snippet",
                "Turn it off to keep it without expanding it.",
                s.set_deep.snippet_enabled,
                |s| s.set_deep.snippet_enabled = !s.set_deep.snippet_enabled,
            )
        }))
        .child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .child(kit.note(hint).grow(1.0).min_w(0.0))
                .child(
                    pill_button(t, "snip-add", "Save snippet", None, true)
                        .shrink_by(0.0)
                        .on_press(save_snippet),
                ),
        );
    kit.tile(
        &icons::FILE_TEXT,
        "Your snippets",
        "Triggers ignore capitals and punctuation. Insert variables for dates, times, clipboard text and more.",
    )
    .side(tally(t, s.snippets.len(), 200))
    .below(beside(kit, left, right))
    .el()
}

// -----------------------------------------------------------------------------
// Learned rules
// -----------------------------------------------------------------------------

fn save_rule(s: &mut AppState) {
    let instruction = s.rule_inst_input.text.trim().to_owned();
    if instruction.is_empty() {
        return;
    }
    let edited = s
        .set_deep
        .rule_editing_id
        .take()
        .and_then(|id| s.cleanup_rules.iter().find(|rule| rule.id == id).cloned());
    if let Some(b) = s.backend.clone() {
        b.upsert_cleanup_rule(UiCleanupRuleInput {
            name: short_name(&instruction),
            instruction,
            source: edited
                .as_ref()
                .map_or_else(|| "user".to_owned(), |rule| rule.source.clone()),
            enabled: edited.as_ref().is_none_or(|rule| rule.enabled),
            id: edited.map(|rule| rule.id),
        });
    }
}

fn dictate_rule(s: &mut AppState) {
    let Some(b) = s.backend.clone() else {
        return;
    };
    if s.set_deep.rule_dictating {
        if let Some(request) = s.set_deep.rule_dictate_req_id.clone() {
            b.stop_cleanup_rule(request, false);
        }
        return;
    }
    let request = format!("rule-{}", ow_automation::actions::new_action_id());
    s.set_deep.rule_dictating = true;
    s.set_deep.rule_dictate_req_id = Some(request.clone());
    b.dictate_cleanup_rule(request);
}

fn polish_rule(s: &mut AppState) {
    let words = s.rule_inst_input.text.trim().to_owned();
    if words.is_empty() || s.set_deep.rule_polishing {
        return;
    }
    if let Some(b) = s.backend.clone() {
        s.set_deep.rule_polishing = true;
        b.polish_cleanup_rule(
            words,
            s.settings.cleanup_provider.clone(),
            s.settings.cleanup_model.clone(),
        );
    }
}

#[must_use]
pub fn rules(kit: &Kit) -> [El; 2] {
    let (s, t) = (kit.s, kit.t);
    let on = s.settings.cleanup_enabled;
    let deep = &s.set_deep;
    let editing = deep.rule_editing_id.is_some();
    let written = !s.rule_inst_input.text.trim().is_empty();
    let teach = kit
        .tile(
            &icons::PLUS,
            if editing { "Edit rule" } else { "Teach a new rule" },
            "Type or dictate an instruction in your own words. Polish asks your AI cleanup model to rewrite it as a clear rule, and you review it before it's saved.",
        )
        .enabled(on)
        .below(text_box(
            t,
            "rule-inst",
            "Rule",
            "Try: Always spell my name \"Alex Rivera\"",
            &s.rule_inst_input,
            56.0,
            |s| &mut s.rule_inst_input,
        ))
        .below(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    pill_button(
                        t,
                        "rule-dictate-btn",
                        if deep.rule_dictating { "Stop" } else { "Dictate" },
                        Some(if deep.rule_dictating {
                            &icons::SQUARE
                        } else {
                            &icons::MIC
                        }),
                        false,
                    )
                    .on_press(|s: &mut AppState| dictate_rule(s)),
                )
                .child(kit.button(
                    "rule-polish-btn",
                    if deep.rule_polishing { "Polishing…" } else { "Polish" },
                    |s, _| polish_rule(s),
                ))
                .child(el().grow(1.0))
                .children(editing.then(|| {
                    kit.button("rule-cancel", "Cancel", |s, _| {
                        s.set_deep.rule_editing_id = None;
                        s.rule_inst_input = TextEdit::new("");
                    })
                }))
                .child(
                    pill_button(
                        t,
                        "rule-add",
                        if editing { "Save rule" } else { "Add rule" },
                        None,
                        on && written,
                    )
                    .on_press(|s: &mut AppState| save_rule(s)),
                ),
        )
        .el();
    let mut list = col().w_full().gap(6.0);
    if s.cleanup_rules.is_empty() {
        list = list.child(nothing_yet(
            kit,
            "No rules yet",
            "Add your first instruction above to start building your learned rules.",
        ));
    }
    for rule in &s.cleanup_rules {
        list = list.child(rule_entry(kit, rule));
    }
    let yours = kit
        .tile(
            &icons::STACK,
            "Your rules",
            "Every rule applies to AI cleanup, and to profiles set to also apply learned rules.",
        )
        .side(tally(t, s.cleanup_rules.len(), 50))
        .below(list)
        .el();
    [teach, yours]
}

fn rule_entry(kit: &Kit, rule: &UiCleanupRule) -> El {
    let t = kit.t;
    let (flip, edit, gone) = (rule.clone(), rule.clone(), rule.id.clone());
    // A rule's name is often just how it starts, and then once is enough.
    let named = !rule
        .instruction
        .starts_with(rule.name.trim_end_matches('…'));
    let (name, detail) = if named && !rule.name.is_empty() {
        (rule.name.as_str(), rule.instruction.as_str())
    } else {
        (rule.instruction.as_str(), "")
    };
    entry(
        kit,
        format!("rule-{}", rule.id),
        name,
        rule.enabled,
        (rule.source == "learned")
            .then(|| badge("Learned", t.purple_text, t.purple_wash))
            .into_iter()
            .collect(),
        detail,
        vec![
            small_switch(
                t,
                format!("rule-en-{}", rule.id),
                format!("Use {}", rule.name),
                rule.enabled,
                move |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.upsert_cleanup_rule(UiCleanupRuleInput {
                            id: Some(flip.id.clone()),
                            name: flip.name.clone(),
                            instruction: flip.instruction.clone(),
                            source: flip.source.clone(),
                            enabled: !flip.enabled,
                        });
                    }
                },
            ),
            kit.button(format!("rule-ed-{}", rule.id), "Edit", move |s, tx| {
                s.set_deep.rule_editing_id = Some(edit.id.clone());
                s.rule_inst_input = TextEdit::new(&edit.instruction);
                tx.focus_when_shown_and_reveal("rule-inst", true);
            }),
            remove(
                t,
                format!("rule-del-{}", rule.id),
                &rule.name,
                move |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.delete_cleanup_rule(gone.clone());
                    }
                },
            ),
        ],
    )
}

// -----------------------------------------------------------------------------
// Profiles
// -----------------------------------------------------------------------------

const IDEAS: [(&str, &str, &Icon, &str); 8] = [
    (
        "Support ticket",
        "A ticket with a title and steps to reproduce",
        &icons::BUG,
        "Format the dictation as a clear support ticket with a short Title, Summary, Steps to reproduce, Expected behavior, Actual behavior, and Environment. Use numbered steps when provided. Omit sections whose information was not spoken. Keep error messages and technical details exact.",
    ),
    (
        "Email",
        "A professional email with a subject line",
        &icons::MAIL,
        "Turn the dictation into a concise, professional email with a Subject line and a readable body. Preserve the speaker's intent and requests. Use short paragraphs. Include a recipient, greeting, or signature only when supplied; do not invent names or commitments.",
    ),
    (
        "Chat message",
        "A short, friendly chat message",
        &icons::MESSAGE,
        "Write the dictation as a short, friendly chat message. Keep it casual and direct, in one or two short paragraphs. No subject line, greeting or sign-off unless one was spoken.",
    ),
    (
        "To-do list",
        "A checklist with one task per line, each starting with a verb",
        &icons::CHECK,
        "Turn the dictation into a checklist with one task per line, each starting with a verb. Keep names, dates and deadlines with their task. Leave out anything that is not a task.",
    ),
    (
        "Meeting notes",
        "Meeting notes with short bullets under Discussed, Decided and Next steps",
        &icons::LIST,
        "Write the dictation as meeting notes with short bullets under Discussed, Decided and Next steps. Put the owner and date beside each next step when they were spoken. Omit empty sections.",
    ),
    (
        "Status update",
        "A brief status update with Done, Doing and Blocked",
        &icons::CHART_COLUMN,
        "Write the dictation as a brief status update with Done, Doing and Blocked. Use one short bullet per item and omit empty sections.",
    ),
    (
        "Commit message",
        "A git commit message: an imperative summary line, then a short body",
        &icons::TERMINAL,
        "Write the dictation as a git commit message: an imperative summary line of at most 72 characters, a blank line, then a short body saying what changed and why. Keep file, function and flag names exact.",
    ),
    (
        "Journal entry",
        "A first-person journal entry in my own voice",
        &icons::BOOK,
        "Write the dictation as a first-person journal entry in my own voice. Fix the grammar, split it into natural paragraphs, and keep my wording and feelings. Do not summarize.",
    ),
];

/// Cells across the page, three to a row while there is room.
fn grid(kit: &Kit, cells: Vec<El>) -> El {
    let across = if kit.wide { 3 } else { 2 };
    let mut lines = col().w_full().gap(12.0);
    let mut cells = cells.into_iter().peekable();
    while cells.peek().is_some() {
        let mut line = row().w_full().gap(12.0);
        for _ in 0..across {
            line = line.child(
                cells
                    .next()
                    .unwrap_or_else(|| el().padding(14.0))
                    .flex_basis(0.0)
                    .grow(1.0)
                    .min_w(0.0),
            );
        }
        lines = lines.child(line);
    }
    lines
}

fn profile_card(
    kit: &Kit,
    key: String,
    mark: &'static Icon,
    ink: Color,
    name: &str,
    words: &str,
) -> El {
    col()
        .key(key)
        .role("button")
        .label(name.to_owned())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(122.0)
        .padding(14.0)
        .gap(3.0)
        .radius(12.0)
        .focus_ring(2.0, 1.0, kit.t.focus_ring_color())
        .child(icon(mark, 22.0).color(ink))
        .child(
            text(name.to_owned())
                .mt(9.0)
                .font(font(14.0, 620.0).lh(19.0))
                .color(kit.t.text)
                .truncate()
                .w_full(),
        )
        .child(
            text(words.to_owned())
                .font(font(12.0, 420.0).lh(15.0))
                .color(kit.t.body)
                .wrap()
                .max_lines(2)
                .w_full(),
        )
}

#[must_use]
pub fn profiles(kit: &Kit) -> [El; 4] {
    let (s, t) = (kit.s, kit.t);
    let standard = profile_tint(t, "green", 0);
    let mut cards = vec![
        profile_card(
            kit,
            "set-prof-standard".into(),
            &icons::WAND_SPARKLES,
            standard.ink,
            "Standard cleanup",
            "Fixes punctuation and removes filler words",
        )
        .fill(standard.rest)
        .hover_fill(standard.hover)
        .on_press(|s: &mut AppState| super::settings::open_page(s, SettingsPage::Cleanup)),
    ];
    for (place, profile) in s.profiles.iter().enumerate() {
        let tint = profile_tint(t, &profile.color, place);
        let (edit, trial) = (profile.clone(), profile.clone());
        cards.push(
            profile_card(
                kit,
                format!("set-prof-{}", profile.id),
                profile_icon(&profile.icon, &profile.name),
                tint.ink,
                &profile.name,
                &profile_summary(&profile.id, &profile.instructions),
            )
            .fill(tint.rest)
            .hover_fill(tint.hover)
            .on_press(move |s: &mut AppState| {
                s.profile_editor = Some(edit_profile_state(&edit));
            })
            .child(
                link_button(t, format!("set-prof-try-{}", profile.id), "Try it")
                    .pin(None, Some(10.0), Some(10.0), None)
                    .on_press(move |s: &mut AppState| {
                        s.set_deep.profile_trial = Some(ProfileTrialState::new(trial.clone()));
                    }),
            ),
        );
    }
    cards.push(
        profile_card(
            kit,
            "set-prof-new".into(),
            &icons::PLUS,
            t.muted,
            "New profile",
            "Say what you want back",
        )
        .border(1.0, t.border_strong)
        .border_dash(4.0, 3.0)
        .hover_fill(t.hover)
        .on_press(|s: &mut AppState| {
            s.profile_editor = Some(ProfileEditorState::default());
        }),
    );
    let ideas = IDEAS
        .iter()
        .filter(|(name, ..)| !s.profiles.iter().any(|p| p.name.eq_ignore_ascii_case(name)))
        .take(6)
        .map(|&(name, words, mark, instructions)| {
            row()
                .key(format!("set-idea-{name}"))
                .role("button")
                .label(name)
                .focusable(true)
                .cursor(Cursor::Pointer)
                .h(62.0)
                .px(14.0)
                .gap(13.0)
                .center_y()
                .radius(10.0)
                .fill(t.sunken)
                .border(1.0, t.border)
                .hover_fill(t.hover)
                .focus_ring(2.0, 1.0, t.focus_ring_color())
                .on_press(move |s: &mut AppState| {
                    s.profile_editor = Some(ProfileEditorState {
                        name: TextEdit::new(name),
                        instructions: TextEdit::new(instructions),
                        color: String::new(),
                        icon: String::new(),
                        ..ProfileEditorState::default()
                    });
                })
                .child(icon(mark, 18.0).color(t.muted))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(text(name).font(font(13.0, 600.0).lh(18.0)).color(t.text))
                        .child(
                            text(words)
                                .font(font(12.0, 420.0).lh(16.0))
                                .color(t.muted)
                                .truncate()
                                .w_full(),
                        ),
                )
        })
        .collect();
    [
        kit.note(
            "Click a profile to edit it. Select its tile on Quick Record to use it for Start.",
        ),
        grid(kit, cards),
        text("Start from an idea")
            .mt(6.0)
            .font(font(13.0, 600.0).lh(18.0))
            .color(t.body),
        grid(kit, ideas),
    ]
}

// -----------------------------------------------------------------------------
// Transforms
// -----------------------------------------------------------------------------

/// Puts a saved transform, or a new one, into the fields.
pub fn open_transform(s: &mut AppState, transform: Option<&TextTransform>) {
    s.set_deep.transform_editing_id = transform.map(|x| x.id.clone());
    s.set_deep.transform_name_input = TextEdit::new(transform.map_or("", |x| &x.name));
    s.set_deep.transform_inst_input = TextEdit::new(transform.map_or("", |x| &x.instruction));
}

fn open_transform_id(s: &mut AppState, id: &str) {
    let found = s.set_deep.transforms.iter().find(|x| x.id == id).cloned();
    open_transform(s, found.as_ref());
}

fn save_transform(s: &mut AppState, tx: &mut Tx) {
    let name = s.set_deep.transform_name_input.text.trim().to_owned();
    let instruction = s.set_deep.transform_inst_input.text.trim().to_owned();
    if name.is_empty() || instruction.is_empty() {
        s.toast(
            "Enter both a name and an instruction.",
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
    let hotkey = s
        .set_deep
        .transforms
        .iter()
        .find(|x| x.id == id)
        .map(|x| x.hotkey.clone())
        .unwrap_or_default();
    if let Some(b) = s.backend.clone() {
        b.save_transform(TextTransform {
            id,
            name,
            instruction,
            hotkey,
        });
    }
}

#[must_use]
pub fn transforms(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let chosen = s.set_deep.transform_editing_id.as_deref();
    let saved = s
        .set_deep
        .transforms
        .iter()
        .find(|x| chosen == Some(x.id.as_str()));
    let left = col()
        .gap(8.0)
        .child(names(
            t,
            "tr",
            s.set_deep
                .transforms
                .iter()
                .map(|x| (x.id.as_str(), x.name.as_str())),
            chosen,
            open_transform_id,
        ))
        .child(
            pill_button(t, "tr-new", "New transform", None, true)
                .w_full()
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    open_transform(s, None);
                    tx.focus_when_shown_and_reveal("tr-name-in", true);
                }),
        )
        .children(saved.map(|x| {
            let gone = x.id.clone();
            row()
                .w_full()
                .gap(8.0)
                .child(
                    kit.button("tr-copy", "Duplicate", |s, _| {
                        let name = free_name(
                            s.set_deep.transform_name_input.text.trim(),
                            s.set_deep.transforms.iter().map(|x| x.name.as_str()),
                        );
                        s.set_deep.transform_editing_id = None;
                        s.set_deep.transform_name_input = TextEdit::new(name);
                    })
                    .grow(1.0),
                )
                .child(
                    kit.button("tr-del", "Delete", move |s, _| {
                        if let Some(b) = s.backend.clone() {
                            b.delete_transform(gone.clone());
                            open_transform(s, None);
                        }
                    })
                    .grow(1.0),
                )
        }));
    let mut starts = row().w_full().gap(8.0).flex_wrap();
    for start in starter_transforms() {
        starts = starts.child(kit.button(
            format!("tr-start-{}", start.id),
            start.name.clone(),
            move |s, _| {
                s.set_deep.transform_inst_input = TextEdit::new(&start.instruction);
                if s.set_deep.transform_name_input.text.trim().is_empty() {
                    s.set_deep.transform_name_input = TextEdit::new(&start.name);
                }
            },
        ));
    }
    let right = col()
        .padding(14.0)
        .gap(10.0)
        .radius(12.0)
        .fill(t.surface)
        .border(1.0, t.border)
        .child(kit.field(
            "Name",
            single_line_input(
                t,
                "tr-name-in",
                "e.g. Make it friendlier",
                &s.set_deep.transform_name_input,
                |s| &mut s.set_deep.transform_name_input,
            ),
        ))
        .child(kit.field(
            "Instruction",
            text_box(
                t,
                "tr-inst-in",
                "Instruction",
                "Say how to change the selected text, e.g. “Make it warmer and shorter. Keep every date.”",
                &s.set_deep.transform_inst_input,
                96.0,
                |s| &mut s.set_deep.transform_inst_input,
            ),
        ))
        .child(kit.field("Start from", starts))
        .children(saved.map(|x| {
            kit.field(
                "Shortcut (optional)",
                binding_shortcut(kit, Bound::Transform(x)).w_full(),
            )
        }))
        .child(kit.note(if saved.is_some() {
            "Select text in any app, then press the shortcut to rewrite it."
        } else {
            "Save it, then give it a shortcut."
        }));
    col()
        .w_full()
        .gap(12.0)
        .child(beside(kit, left, right))
        .child(row().w_full().justify_end().child(
            pill_button(t, "tr-save-btn", "Save transform", None, true).on_press(save_transform),
        ))
}

// -----------------------------------------------------------------------------
// Actions
// -----------------------------------------------------------------------------

fn new_action(s: &mut AppState) {
    s.set_deep.action_gallery_open = true;
    if let Some(b) = s.backend.clone() {
        b.action_library();
    }
}

fn edit_action(s: &mut AppState, action: &Action) {
    s.set_deep.action_draft = Some(ActionEditModalState::from_action(
        action.clone(),
        Some(action.clone()),
    ));
}

fn action_switch(kit: &Kit, key: String, action: &Action) -> El {
    let (id, on) = (action.id.clone(), action.enabled);
    switch(
        kit.t,
        key,
        format!("Use {}", action.name),
        on,
        move |s, _| {
            if let Some(b) = s.backend.clone() {
                b.set_action_enabled(id.clone(), !on);
                b.action_library();
            }
        },
    )
}

#[must_use]
pub fn actions(kit: &Kit) -> [El; 3] {
    let (s, t) = (kit.s, kit.t);
    let all: Vec<Action> = match &s.set_deep.action_library {
        Some(library) => library.actions.clone(),
        None => s
            .automation_actions
            .iter()
            .map(|a| a.to_action().normalized())
            .collect(),
    };
    let is_agent = |a: &&Action| a.id == "agent" && a.kind == ActionKind::InstalledAgent;
    let mut list = col().w_full().gap(8.0);
    let mut empty = true;
    for action in all.iter().filter(|a| !is_agent(a)) {
        empty = false;
        let (edit, gone) = (action.clone(), (action.id.clone(), action.name.clone()));
        let mut badges = Vec::new();
        if let Some(spoken) = action.spoken_names.first() {
            badges.push(badge(
                format!("Say “{spoken}”"),
                t.purple_text,
                t.purple_wash,
            ));
        }
        let shortcut = s
            .automation_actions
            .iter()
            .find(|item| item.id == action.id)
            .map(|item| binding_shortcut(kit, Bound::Action(item)).w(150.0));
        let mut controls: Vec<El> = shortcut.into_iter().collect();
        controls.extend([
            action_switch(kit, format!("act-tog-{}", action.id), action),
            kit.button(format!("act-edit-{}", action.id), "Edit", move |s, _| {
                edit_action(s, &edit);
            }),
            remove(
                t,
                format!("act-del-{}", action.id),
                &action.name,
                move |s, _| s.set_deep.action_delete_confirm = Some(gone.clone()),
            ),
        ]);
        list = list.child(entry(
            kit,
            format!("auto-act-{}", action.id),
            &action.name,
            action.enabled,
            badges,
            &describe_action(action),
            controls,
        ));
    }
    let list = if empty {
        nothing_yet(
            kit,
            "No actions yet",
            "Send what you say to a chat, a webhook or your own program, with its own shortcut or by name.",
        )
        .py(20.0)
        .child(
            pill_button(t, "act-open-gallery", "Add an action", None, true)
                .mt(9.0)
                .on_press(|s: &mut AppState| new_action(s)),
        )
    } else {
        list.child(
            row().child(
                pill_button(t, "act-open-gallery", "Add an action", None, true)
                    .on_press(|s: &mut AppState| new_action(s)),
            ),
        )
    };
    [
        agent_hotkey(kit, all.iter().find(is_agent)),
        kit.group("Your actions", ""),
        list,
    ]
}

/// The shortcut that hands what you say to a coding agent.
fn agent_hotkey(kit: &Kit, saved: Option<&Action>) -> El {
    let (s, t) = (kit.s, kit.t);
    let wash = blend(t.surface, t.purple, 0.12);
    let mut body = col().grow(1.0).min_w(0.0).gap(9.0).child(
        col()
            .w_full()
            .gap(1.0)
            .child(
                text("Agent hotkey")
                    .font(font(14.7, 620.0).lh(20.0))
                    .color(t.text),
            )
            .child(kit.note(match saved {
                Some(action) => describe_action(action),
                None => {
                    "Press a shortcut, say what you need, and your coding agent takes it from there."
                        .into()
                }
            })),
    );
    if let Some(action) = saved {
        body = body
            .child(agent_buttons(kit, action))
            .children(s.set_deep.agent_card_message.clone().map(|m| kit.note(m)));
    } else {
        body = body.child(agent_choices(kit)).child(
            row().gap(8.0).child(
                pill_button(t, "agent-setup-btn", "Set it up", None, true)
                    .on_press(|s: &mut AppState| set_up_agent(s)),
            ),
        );
    }
    row()
        .w_full()
        .px(15.0)
        .py(14.0)
        .gap(13.0)
        .radius(12.0)
        .gradient(wash, t.surface)
        .border(1.0, blend(t.border, t.purple, 0.45))
        .child(
            el().size(36.0, 36.0)
                .shrink_by(0.0)
                .center()
                .radius(9.0)
                .fill(blend(t.surface, t.purple, 0.28))
                .child(icon(&icons::WAND_SPARKLES, 18.0).color(t.purple_text)),
        )
        .child(body)
        .children(saved.map(|action| action_switch(kit, "agent-hk-en".into(), action)))
}

fn agent_buttons(kit: &Kit, action: &Action) -> El {
    let (s, t) = (kit.s, kit.t);
    let (tried, edit) = (action.clone(), action.clone());
    let gone = (action.id.clone(), action.name.clone());
    let trial = match s.set_deep.active_action_trial.clone() {
        Some(handle) => {
            danger_button(t, "agent-stop-try", "Stop", None).on_press(move |s: &mut AppState| {
                if let Some(b) = s.backend.clone() {
                    b.cancel_action_trial(handle.clone());
                } else {
                    s.set_deep.active_action_trial = None;
                }
            })
        }
        None => kit.button("agent-try", "Try it", move |s, _| {
            if let Some(b) = s.backend.clone() {
                s.set_deep.agent_card_message = Some("Asking your agent…".into());
                b.try_action_edit(
                    ow_automation::actions::desktop::ActionEdit {
                        baseline: Some(tried.clone()),
                        draft: tried.clone(),
                    },
                    "Say hello in one short sentence.".to_owned(),
                    None,
                );
            }
        }),
    };
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .children(
            s.automation_actions
                .iter()
                .find(|item| item.id == action.id)
                .map(|item| binding_shortcut(kit, Bound::Action(item))),
        )
        .child(trial)
        .child(kit.button("agent-customize", "Customize", move |s, _| {
            edit_action(s, &edit);
        }))
        .child(kit.button("agent-remove", "Remove", move |s, _| {
            s.set_deep.action_delete_confirm = Some(gone.clone());
        }))
}

fn agent_choices(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let mut agents = vec![
        ("claude_code", "CC", Color::srgb(0xd97757)),
        ("codex", "Cx", t.green),
        ("opencode_cli", "OC", t.purple),
    ];
    let host = s.settings.remote_paired_host.as_deref();
    if host.is_some() {
        agents.push(("remote_host", "PC", t.accent));
    }
    let mut choices = row().w_full().gap(8.0).flex_wrap();
    for (id, letters, tone) in agents {
        let there =
            id == "remote_host" || s.installed_agents.iter().any(|a| a.id == id && a.available);
        let on = s.set_deep.selected_agent_choice == id;
        let name = agent_label(id);
        choices = choices.child(
            row()
                .key(format!("ag-pick-{id}"))
                .role("radio")
                .label(name)
                .checked(on)
                .focusable(true)
                .cursor(Cursor::Pointer)
                .w(196.0)
                .h(42.0)
                .px(9.0)
                .gap(9.0)
                .center_y()
                .radius(9.0)
                .fill(if on { t.tint } else { Color::TRANSPARENT })
                .border(1.0, if on { t.accent } else { t.border_strong })
                .hover_border(if on { t.accent } else { t.off })
                .focus_ring(2.0, 1.0, t.focus_ring_color())
                .on_press(move |s: &mut AppState| {
                    s.set_deep.selected_agent_choice = id.to_owned();
                })
                .child(
                    el().size(28.0, 28.0)
                        .shrink_by(0.0)
                        .center()
                        .radius(7.0)
                        .fill(blend(t.surface, tone, 0.2))
                        .border(1.0, blend(t.surface, tone, 0.45))
                        .child(text(letters).font(font(12.0, 700.0).lh(16.0)).color(tone)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(text(name).font(font(13.0, 600.0).lh(17.0)).color(if there {
                            t.text
                        } else {
                            t.muted
                        }))
                        .child(
                            text(match host {
                                Some(host) if id == "remote_host" => host.to_owned(),
                                _ if there => "Found".into(),
                                _ => "Not found".into(),
                            })
                            .font(font(12.0, 420.0).lh(15.0))
                            .color(if there { t.green_text } else { t.muted })
                            .truncate(),
                        ),
                ),
        );
    }
    kit.field("Agent", choices)
}

fn set_up_agent(s: &mut AppState) {
    let agent = s.set_deep.selected_agent_choice.clone();
    let mode = if agent == "remote_host" {
        "ask"
    } else {
        "handoff"
    };
    let name = agent_label(&agent);
    let draft = Action {
        id: "agent".into(),
        name: "Agent hotkey".into(),
        kind: ActionKind::InstalledAgent,
        params: BTreeMap::from([
            ("agent".to_owned(), json!(agent)),
            ("mode".to_owned(), json!(mode)),
            ("output".to_owned(), json!("scratchpad")),
        ]),
        hotkey: String::new(),
        shaping: ActionShaping::Cleanup,
        spoken_names: vec![name.to_owned()],
        description: format!("Coding tasks for {name}"),
        enabled: true,
    };
    s.set_deep.action_draft = Some(ActionEditModalState::from_action(draft, None));
}

// -----------------------------------------------------------------------------
// Hooks
// -----------------------------------------------------------------------------

/// Everything a hook's row needs, whichever of the three kinds it is.
struct Hook {
    item: HookItem,
    kind: HookKind,
    id: String,
    name: String,
    target: String,
    on: bool,
    badges: Vec<El>,
}

fn hook_entry(kit: &Kit, hook: Hook) -> El {
    let t = kit.t;
    let Hook {
        item,
        kind,
        id,
        name,
        target,
        on,
        badges,
    } = hook;
    let testing = kit.s.set_deep.hook_testing_id.as_deref() == Some(id.as_str());
    let (edit, flip, tested) = (item.clone(), item, id.clone());
    let mut controls = Vec::new();
    if kind != HookKind::Filter {
        controls.push(kit.button(
            format!("hk-test-{id}"),
            if testing { "Testing…" } else { "Test" },
            move |s, _| {
                s.set_deep.hook_testing_id = Some(tested.clone());
                if let Some(b) = s.backend.clone() {
                    b.test_hook(kind, tested.clone());
                }
            },
        ));
    }
    controls.push(kit.button(format!("hk-ed-{id}"), "Edit", move |s, _| {
        s.set_deep.hook_editor = Some(HookEditorState::from_item(&edit));
    }));
    controls.push(switch(
        t,
        format!("hk-en-{id}"),
        format!("Use {name}"),
        on,
        move |s, _| {
            let mut next = flip.clone();
            match &mut next {
                HookItem::Webhook(hook) => hook.enabled = !on,
                HookItem::Program(hook) => hook.enabled = !on,
                HookItem::Filter(hook) => hook.enabled = !on,
            }
            if let Some(b) = s.backend.clone() {
                b.save_hook(next);
            }
        },
    ));
    entry(
        kit,
        format!("hk-{id}"),
        &name,
        on,
        badges,
        &target,
        controls,
    )
}

#[must_use]
pub fn hooks(kit: &Kit) -> [El; 3] {
    let (s, t) = (kit.s, kit.t);
    let none = Vec::new;
    let (webhooks, programs, filters) = match &s.hooks_state {
        Some(all) => (
            all.webhooks.clone(),
            all.programs.clone(),
            all.filters.clone(),
        ),
        None => (none(), Vec::new(), Vec::new()),
    };
    let last = |id: &str| {
        s.hooks_state
            .as_ref()
            .and_then(|all| all.recent.get(id)?.first())
            .map(|run| outcome(t, run.ok, run.message.clone()))
    };
    let webhooks = webhooks
        .into_iter()
        .map(|hook| {
            let open = hook
                .url
                .trim_start()
                .starts_with("http://")
                .then(|| badge("Unencrypted", t.amber_text, t.amber_wash));
            Hook {
                kind: HookKind::Webhook,
                id: hook.id.clone(),
                name: hook.name.clone(),
                target: hook.url.clone(),
                on: hook.enabled,
                badges: open.into_iter().chain(last(&hook.id)).collect(),
                item: HookItem::Webhook(hook),
            }
        })
        .collect();
    let programs = programs
        .into_iter()
        .map(|hook| Hook {
            kind: HookKind::Program,
            id: hook.id.clone(),
            name: hook.name.clone(),
            target: hook.program.clone(),
            on: hook.enabled,
            badges: last(&hook.id).into_iter().collect(),
            item: HookItem::Program(hook),
        })
        .collect();
    let filters = filters
        .into_iter()
        .map(|hook| Hook {
            kind: HookKind::Filter,
            id: hook.id.clone(),
            name: hook.name.clone(),
            target: match hook.kind {
                FilterKind::Http => hook.url.clone(),
                FilterKind::Program => hook.program.clone(),
            },
            on: hook.enabled,
            badges: vec![badge(
                match hook.stage {
                    FilterStage::BeforeCleanup => "Before cleanup",
                    FilterStage::AfterCleanup => "After cleanup",
                },
                t.purple_text,
                t.purple_wash,
            )],
            item: HookItem::Filter(hook),
        })
        .collect();
    let list =
        |mark, words: [&str; 4], add: [&'static str; 2], kind: HookKind, hooks: Vec<Hook>| {
            let [title, detail, empty, hint] = words;
            let mut rows = col().w_full().gap(8.0);
            if hooks.is_empty() {
                rows = rows.child(nothing_yet(kit, empty, hint));
            }
            for hook in hooks {
                rows = rows.child(hook_entry(kit, hook));
            }
            let [key, label] = add;
            kit.tile(mark, title, detail)
                .below(rows)
                .below(row().child(kit.button(key, label, move |s, _| {
                    s.set_deep.hook_editor = Some(HookEditorState::new_blank(kind));
                })))
        };
    [
        list(
            &icons::WEBHOOK,
            [
                "Webhooks",
                "Send events such as finished dictations to a web address, signed so it can check them.",
                "No webhooks yet",
                "Add one to send finished dictations to a web address.",
            ],
            ["hook-add-wh", "Add webhook"],
            HookKind::Webhook,
            webhooks,
        )
        .el(),
        list(
            &icons::TERMINAL,
            [
                "Programs",
                "Run a program on this computer when something happens, with the event as JSON on its input.",
                "No programs yet",
                "Add one to run your own script when you dictate.",
            ],
            ["hook-add-prog", "Add program"],
            HookKind::Program,
            programs,
        )
        .el(),
        list(
            &icons::FILTER,
            [
                "Text filters",
                "Let a web address or a program change your words, before or after AI cleanup.",
                "No text filters yet",
                "Add one to let your own tool fix words before they're pasted.",
            ],
            ["hook-add-flt", "Add filter"],
            HookKind::Filter,
            filters,
        )
        .below(
            text("Added by your programs")
                .mt(4.0)
                .font(font(13.0, 600.0).lh(17.0))
                .color(t.text),
        )
        .below(kit.note(
            "A program on this computer can add a filter for a minute at a time through the live API, once you allow Change dictated text in API & MCP.",
        ))
        .below(row().child(link_button(t, "hook-open-mcp", "Open API & MCP").on_press(
            |s: &mut AppState| super::settings::open_page(s, SettingsPage::Mcp),
        )))
        .el(),
    ]
}

// -----------------------------------------------------------------------------
// Plugins
// -----------------------------------------------------------------------------

#[must_use]
pub fn plugins(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let state = s.plugins_state.as_ref();
    let installed = state.map(|p| p.plugins.as_slice()).unwrap_or_default();
    let paused = state.is_some_and(|p| p.paused).then(|| {
        kit.warning(
            "Plugins are paused",
            "OPENWHISPER_DISABLE_PLUGINS is set. Restart without that variable to run them.",
        )
        .el()
    });
    let mut add = kit
        .tile(
            &icons::DOWNLOAD,
            "Add a plugin",
            "Paste a public GitHub repository or file URL, or choose a .py plugin file.",
        )
        .below(single_line_input(
            t,
            "plug-gh-url",
            "https://github.com/owner/repository",
            &s.set_deep.plugin_github_url,
            |s| &mut s.set_deep.plugin_github_url,
        ))
        .below(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    pill_button(
                        t,
                        "plug-add-gh",
                        if s.set_deep.plugin_busy {
                            "Adding…"
                        } else {
                            "Add from GitHub"
                        },
                        None,
                        true,
                    )
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        let url = s.set_deep.plugin_github_url.text.trim().to_owned();
                        if url.is_empty() {
                            s.toast("Enter a GitHub plugin URL", ToastTone::Warning, tx);
                        } else if let Some(b) = s.backend.clone() {
                            s.set_deep.plugin_busy = true;
                            b.add_plugin_from_github(url);
                        }
                    }),
                )
                .child(kit.button("plug-browse-py", "Choose file…", |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.pick_action_program(ProgramPickTarget::PluginLocalFile);
                    }
                })),
        );
    let file = s.set_deep.plugin_local_path.text.trim();
    if !file.is_empty() {
        add = add.below(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(kit.note(file).grow(1.0).min_w(0.0))
                .child(kit.button("plug-add-local", "Add this file", |s, _| {
                    let path = s.set_deep.plugin_local_path.text.trim().to_owned();
                    if let Some(b) = s.backend.clone() {
                        s.set_deep.plugin_busy = true;
                        b.add_plugin_from_file(path);
                    }
                })),
        );
    }
    add =
        add.below(kit.note("New plugins stay off until you enable them. Only run code you trust."));
    if let Some(problem) = &s.set_deep.plugin_error {
        add = add.below(
            text(problem.clone())
                .font(font(12.0, 500.0).lh(16.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }
    let mut list = col().w_full().gap(8.0);
    if installed.is_empty() {
        list = list.child(nothing_yet(
            kit,
            "No plugins yet",
            "Add one above to review its code and options.",
        ));
    }
    for item in installed {
        let plugin = item.plugin.clone();
        let key = |word: &str| format!("plug-{word}-{}", item.plugin.id);
        let on = plugin.enabled;
        let details = plugin.clone();
        let mut badges = vec![badge(format!("v{}", plugin.version), t.muted, t.border)];
        badges.extend(
            item.runs
                .first()
                .map(|run| outcome(t, run.ok, format!("{} ({} ms)", run.result, run.elapsed_ms))),
        );
        list = list.child(entry(
            kit,
            key("row"),
            &item.plugin.name,
            on,
            badges,
            &item.plugin.description,
            vec![
                kit.button(key("det"), "Details", move |s, _| {
                    s.set_deep.plugin_option_drafts = plugin_option_drafts(&details);
                    s.set_deep.plugin_details_id = Some(details.id.clone());
                }),
                switch(
                    t,
                    key("en"),
                    format!("Use {}", item.plugin.name),
                    on,
                    move |s, _| {
                        let (id, digest) = (plugin.id.clone(), plugin.digest.clone());
                        if !on {
                            // Turning one on runs its code, so that is asked first.
                            s.set_deep.plugin_trust_confirm =
                                Some((id, digest, plugin.name.clone()));
                        } else if let Some(b) = s.backend.clone() {
                            b.change_plugin(id, digest, PluginChange::TurnOff);
                        }
                    },
                ),
            ],
        ));
    }
    let mut yours = kit.tile(
        &icons::LAYOUT_GRID,
        "Installed plugins",
        "Review code, change options and check recent runs. Disable all plugins to troubleshoot.",
    );
    if installed.iter().any(|item| item.plugin.enabled) {
        yours = yours.side(kit.button("plug-disable-all", "Disable all", |s, _| {
            if let Some(b) = s.backend.clone() {
                b.disable_plugins();
            }
        }));
    }
    col()
        .children(paused)
        .child(add.el())
        .child(yours.below(list).el())
}

// -----------------------------------------------------------------------------
// API & MCP
// -----------------------------------------------------------------------------

type Permission = (&'static str, &'static Icon, &'static str, &'static str);

/// What an assistant may change in what is saved.
const ASSISTANT: [Permission; 3] = [
    (
        "mcp_retitle_transcriptions",
        &icons::TYPE_TEXT,
        "Rename dictations",
        "Keep the original text and source filename.",
    ),
    (
        "mcp_retitle_meetings",
        &icons::USERS,
        "Rename finished meetings",
        "Change titles of local saved meetings.",
    ),
    (
        "mcp_manage_annotations",
        &icons::FILE_TEXT,
        "Attach agent notes & tags",
        "Let agents add summaries, notes, tags, and external links without changing transcript text.",
    ),
];

/// What a program on this computer, or an assistant, may do as it happens.
const LIVE: [Permission; 12] = [
    (
        "api_live_events",
        &icons::AUDIO_LINES,
        "Follow live events",
        "A program can read your finished dictations, the actions you run and meeting lines as they happen, like reading history.",
    ),
    (
        "api_run_actions",
        &icons::ZAP,
        "Run actions",
        "Start your saved actions with text a program sends, and show its notices.",
    ),
    (
        "api_control_recording",
        &icons::MIC,
        "Start recordings",
        "Turn on the microphone to dictate, and stop or cancel a recording.",
    ),
    (
        "api_text_filters",
        &icons::TYPE_TEXT,
        "Change dictated text",
        "Let a program on this computer rewrite or hold back words before they're pasted or sent to an action. Words for coding agents also need the switch below.",
    ),
    (
        "api_agent_prompts",
        &icons::TERMINAL,
        "Send words to my coding agents",
        "Lets a program run your Agent hotkey with its own words. Needs Run actions too.",
    ),
    (
        "api_control_meetings",
        &icons::USERS,
        "Control Meeting Mode",
        "Start, pause, resume, end, background, retry or open Meeting Mode.",
    ),
    (
        "api_meeting_intelligence",
        &icons::SPARKLES,
        "Act as Meeting Intelligence",
        "Let a connected agent run live meeting insights, notes, transcript cleanup, custom reports, and post-meeting finalization (your edits stay protected).",
    ),
    (
        "api_read_walkthroughs",
        &icons::FILE_TEXT,
        "Read saved walkthroughs",
        "List and read saved walkthrough transcripts, write-ups and screenshots.",
    ),
    (
        "api_control_walkthroughs",
        &icons::CAMERA,
        "Control walkthroughs & screenshots",
        "Start, snap, pause, edit, finish or cancel walkthroughs, run write-ups, or take screenshots.",
    ),
    (
        "api_manage_personalization",
        &icons::BOOK,
        "Manage dictionary, snippets & styles",
        "Add or remove personal dictionary terms and snippets, adjust app styles, and switch languages or quick-record profile.",
    ),
    (
        "api_manage_cleanup_rules",
        &icons::LIST,
        "Manage learned cleanup rules",
        "Add, edit or remove learned transcript cleanup rules that guide how AI cleanup rewrites future dictations.",
    ),
    (
        "api_control_app",
        &icons::CPU,
        "Control models, devices, files & windows",
        "Switch speech models, select microphones, transcribe local audio files, reconnect remote host, and control windows/Scratchpad.",
    ),
];

/// One of the lines inside the permission panels.
fn allowance(kit: &Kit, mark: &'static Icon, name: &str, detail: &str, control: El) -> El {
    row()
        .w_full()
        .py(5.0)
        .gap(12.0)
        .center_y()
        .child(
            el().h_full()
                .shrink_by(0.0)
                .child(
                    icon(mark, 17.0)
                        .mt(1.0)
                        .color(icons::tint(kit.t, mark, kit.t.muted)),
                ),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(name.to_owned())
                        .font(font(13.0, 600.0).lh(17.0))
                        .color(kit.t.text)
                        .wrap()
                        .w_full(),
                )
                .child(kit.note(detail)),
        )
        .child(control)
}

fn allowances(kit: &Kit, all: &[Permission]) -> Vec<El> {
    all.iter()
        .map(|&(key, mark, name, detail)| {
            let on = kit.s.set_deep.core_on(key);
            allowance(
                kit,
                mark,
                name,
                detail,
                switch(kit.t, format!("sw-{key}"), name, on, move |s, _| {
                    s.save_core(key, !on);
                }),
            )
        })
        .collect()
}

fn panel(kit: &Kit, mark: &'static Icon, title: &str, detail: &str) -> El {
    col()
        .w_full()
        .padding(17.0)
        .gap(10.0)
        .radius(12.0)
        .fill(kit.t.surface)
        .border(1.0, kit.t.border)
        .child(
            row()
                .w_full()
                .gap(13.0)
                .child(
                    icon(mark, 17.0)
                        .mt(1.0)
                        .color(icons::tint(kit.t, mark, kit.t.muted)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text(title.to_owned())
                                .font(font(13.0, 600.0).lh(17.0))
                                .color(kit.t.text),
                        )
                        .child(kit.note(detail)),
                ),
        )
}

/// An address to copy, or why there is none yet.
fn address(kit: &Kit, key: &'static str, url: Option<String>, wait: &'static str) -> El {
    let t = kit.t;
    let shown = url.clone().unwrap_or_else(|| wait.to_owned());
    let button = pill_button(t, key, "Copy address", None, false)
        .h(36.0)
        .shrink_by(0.0);
    row()
        .w_full()
        .gap(8.0)
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .h(36.0)
                .px(12.0)
                .center_y()
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    text(shown)
                        .font(font(13.0, 440.0).lh(18.0))
                        .color(if url.is_some() { t.text } else { t.faint })
                        .selectable(true)
                        .truncate()
                        .min_w(0.0),
                ),
        )
        .child(match url {
            Some(url) => button.on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.copy_text(key, url.clone(), tx);
            }),
            None => button.opacity(0.5).disabled(true),
        })
}

#[must_use]
pub fn mcp(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let servers = s.server_statuses.as_ref();
    let running = servers.is_some_and(|all| all.mcp_server.running);
    let status = row()
        .w_full()
        .px(18.0)
        .py(13.0)
        .gap(14.0)
        .center_y()
        .radius(12.0)
        .fill(t.surface)
        .border(1.0, t.border)
        .child(
            el().size(7.0, 7.0)
                .radius(4.0)
                .fill(if running { t.green } else { t.off }),
        )
        .child(
            text(if running {
                "On · Assistants on this computer can search your saved dictations and meetings."
            } else {
                "Off · Turn on to let an assistant search your saved dictations and meetings."
            })
            .font(font(13.0, 480.0).lh(18.0))
            .color(t.text)
            .wrap()
            .grow(1.0)
            .min_w(0.0),
        )
        .child(switch(
            t,
            "mcp-main-sw",
            "Enable MCP",
            running,
            move |s, _| {
                if !running {
                    s.set_deep.mcp_confirm_start_open = true;
                } else if let Some(b) = s.backend.clone() {
                    b.set_server_enabled("mcp_server".into(), false);
                }
            },
        ));

    let reads = s.set_deep.core_on("mcp_settings_access");
    let permissions = panel(
        kit,
        &icons::KEY,
        "Permissions",
        "Read-only by default. Optional changes are off until you allow them.",
    )
    .child(allowance(
        kit,
        &icons::HISTORY,
        "Read saved text",
        "Search saved dictations, transcripts and meeting insights whenever MCP is on.",
        badge("Included", t.green_text, t.green_wash),
    ))
    .children(allowances(kit, &ASSISTANT))
    .child(allowance(
        kit,
        &icons::LAYOUT_GRID,
        "Read app preferences",
        "Read supported preferences. Allow individual changes below.",
        switch(
            t,
            "mcp-perm-writes",
            "Read app preferences",
            reads,
            move |s, _| s.save_core("mcp_settings_access", !reads),
        ),
    ))
    .child(preferences(kit, reads))
    .child(kit.note("Never allowed: deletion, transcript edits, audio access or permission changes. A cloud-powered assistant may send saved text to its provider."));

    let live_url = servers
        .filter(|all| all.history_api.running)
        .map(|all| all.history_api.url.clone());
    let live_on = live_url.is_some();
    let live = panel(
        kit,
        &icons::AUDIO_LINES,
        "Live API",
        "Your own programs can follow along as you dictate and, if you allow it, act for you.",
    )
    .child(allowance(
        kit,
        &icons::SERVER,
        "Run the live API",
        "Listens on this computer only.",
        switch(t, "api-srv-sw", "Run the live API", live_on, move |s, _| {
            if let Some(b) = s.backend.clone() {
                b.set_server_enabled("history_api".into(), !live_on);
            }
        }),
    ))
    .children(allowances(kit, &LIVE))
    .child(kit.note(
        "These also apply to assistants connected over MCP. Each is checked on every request.",
    ))
    .child(kit.field(
        "Live API address",
        address(
            kit,
            "api-copy-url",
            live_url,
            "Turn on the live API to get its address",
        ),
    ));
    let connections = s.set_deep.mcp_connections.as_ref();
    let subscribed = connections.map_or(0, |c| c.subscriptions);
    let pushes = s.set_deep.core_on("mcp_events_enabled");
    let events = panel(
        kit,
        &icons::SEND,
        "MCP Events",
        "Agents subscribe to events over MCP, and RustyWhisper sends them signed webhooks.",
    )
    .child(allowance(
        kit,
        &icons::BOOK,
        "Let agents subscribe",
        "An assistant over MCP chooses the web address, and it receives what you dictate (the events it subscribes to).",
        switch(
            t,
            "sw-mcp_events_enabled",
            "Let agents subscribe",
            pushes,
            move |s, _| s.save_core("mcp_events_enabled", !pushes),
        ),
    ))
    .child(kit.note(format!(
        "Connected now: {} programs, {} channels, {subscribed} subscriptions.",
        connections.map_or(0, |c| c.programs),
        connections.map_or(0, |c| c.channels),
    )))
    .child(
        row()
            .gap(8.0)
            .child(kit.button("mcp-conn-refresh", "Refresh", |s, _| {
                if let Some(b) = s.backend.clone() {
                    b.refresh_mcp_connections();
                }
            }))
            .children((subscribed > 0).then(|| {
                kit.button("mcp-conn-clear-subs", "Clear subscriptions", |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.clear_mcp_subscriptions();
                    }
                })
            })),
    );
    let pair = |left: El, right: El| {
        if kit.wide {
            let half = |side: El| side.flex_basis(0.0).grow(1.0).min_w(0.0);
            // Each as tall as what it holds: one is much longer than the other.
            row()
                .w_full()
                .gap(12.0)
                .items_start()
                .child(half(left))
                .child(half(right))
        } else {
            col().w_full().gap(12.0).child(left).child(right)
        }
    };
    col()
        .child(status)
        .child(pair(connection(kit, running), permissions))
        .child(kit.group("Live events and automation", ""))
        .child(pair(live, events))
}

/// Where the assistant connects, and what to paste into it.
fn connection(kit: &Kit, running: bool) -> El {
    let (s, t) = (kit.s, kit.t);
    let port = match s.settings.mcp_port {
        0 => 8767,
        port => port,
    };
    let url = s.server_statuses.as_ref().filter(|_| running).map_or_else(
        || format!("http://127.0.0.1:{port}/mcp"),
        |all| format!("{}/mcp", all.mcp_server.url.trim_end_matches('/')),
    );
    let format = s.set_deep.mcp_format;
    let step = |words: &'static str| {
        text(words)
            .mt(3.0)
            .font(font(13.0, 600.0).lh(18.0))
            .color(t.text)
    };
    let copy = |key: &'static str, label: &'static str, kind: McpSetupKind, main: bool| {
        let url = url.clone();
        let button = pill_button(t, key, label, None, main).w_full();
        if running {
            button.on_press(move |s: &mut AppState| {
                if let Some(b) = s.backend.clone() {
                    s.set_deep.mcp_busy = true;
                    b.copy_mcp_setup(kind, url.clone());
                }
            })
        } else {
            button.opacity(0.5).disabled(true)
        }
    };
    let mut body = panel(
        kit,
        &icons::SERVER,
        "Connection",
        "Connect your assistant in two simple steps.",
    )
    .child(step("1. Point your assistant here"))
    .child(kit.field(
        "Local MCP address",
        address(
            kit,
            "mcp-copy-url",
            running.then(|| url.clone()),
            "Enable MCP to get your connection URL",
        ),
    ))
    .child(step("2. Set up your assistant"))
    .child(kit.options(
        "mcp-fmt",
        &[
            ("prompt", "Setup prompt", ""),
            ("claude", "Claude Code", ""),
            ("json", "Cursor", ""),
            ("chatgpt", "ChatGPT", ""),
        ],
        match format {
            McpClientFormat::Prompt => "prompt",
            McpClientFormat::ClaudeCode => "claude",
            McpClientFormat::GenericJson => "json",
            McpClientFormat::Chatgpt => "chatgpt",
        },
        true,
        |s, picked, _| {
            let format = match picked {
                "claude" => McpClientFormat::ClaudeCode,
                "json" => McpClientFormat::GenericJson,
                "chatgpt" => McpClientFormat::Chatgpt,
                _ => McpClientFormat::Prompt,
            };
            s.set_deep.mcp_format = format;
            s.set_deep.mcp_preview_text = String::new();
            if let Some(b) = s.backend.clone() {
                b.preview_mcp_setup(format.setup_kind());
            }
        },
    ));
    if !running {
        body = body.child(kit.note("Turn MCP on, then copy the setup."));
    }
    body = body
        .child(copy(
            "mcp-copy-setup",
            format.copy_label(),
            format.setup_kind(),
            running,
        ))
        .child(disclosure(
            kit,
            "mcp-toggle-prev",
            "Preview",
            s.set_deep.mcp_preview_open,
            |s| s.set_deep.mcp_preview_open = !s.set_deep.mcp_preview_open,
        ));
    if s.set_deep.mcp_preview_open {
        let preview = if s.set_deep.mcp_preview_text.is_empty() {
            format.setup_kind().preview(&url, "this-computer")
        } else {
            s.set_deep.mcp_preview_text.clone()
        };
        body = body.child(
            text(preview)
                .w_full()
                .padding(11.0)
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .font(font(12.0, 440.0).lh(17.0))
                .color(t.body)
                .wrap()
                .selectable(true),
        );
    }
    body = body
        .child(kit.note("Access token: already included when you copy the setup above."))
        .child(copy(
            "mcp-copy-tok",
            "Copy token",
            McpSetupKind::Token,
            false,
        ))
        .child(disclosure(
            kit,
            "mcp-adv-toggle",
            "Advanced connection",
            s.set_deep.mcp_advanced_open,
            |s| s.set_deep.mcp_advanced_open = !s.set_deep.mcp_advanced_open,
        ));
    if s.set_deep.mcp_advanced_open {
        body = body
            .child(
                row()
                    .w_full()
                    .gap(12.0)
                    .center_y()
                    .child(
                        text("Port")
                            .font(font(13.0, 450.0).lh(18.0))
                            .color(t.text)
                            .grow(1.0),
                    )
                    .child(kit.number(
                        "mcp-port",
                        "MCP port",
                        port.into(),
                        (1024..=65_535, 1),
                        !running,
                        |s, port| save!(s, mcp_port: port as u16),
                    )),
            )
            .child(kit.note(if running {
                "Turn MCP off before changing the port."
            } else {
                "Listens on this computer only."
            }));
    }
    body
}

/// A line that opens what is under it.
fn disclosure(
    kit: &Kit,
    key: &str,
    label: &'static str,
    open: bool,
    flip: fn(&mut AppState),
) -> El {
    let t = kit.t;
    row()
        .key(key.to_owned())
        .role("button")
        .label(label)
        .expanded(open)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(26.0)
        .px(6.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .hover_fill(t.hover)
        .focus_ring(2.0, 0.0, t.focus_ring_color())
        .on_press(move |s: &mut AppState| flip(s))
        .child(
            icon(
                if open {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                12.0,
            )
            .color(t.muted),
        )
        .child(text(label).font(font(13.0, 450.0).lh(18.0)).color(t.body))
}

/// The preferences a connected assistant may change, one switch each.
fn preferences(kit: &Kit, reads: bool) -> El {
    let (s, t) = (kit.s, kit.t);
    let open = s.set_deep.mcp_preferences_open;
    let head = row()
        .w_full()
        .center_y()
        .justify_between()
        .child(disclosure(
            kit,
            "mcp-prefs",
            "Choose individual preferences",
            open,
            |s| s.set_deep.mcp_preferences_open = !s.set_deep.mcp_preferences_open,
        ))
        .children((!reads).then(|| {
            text("Needs read access")
                .font(font(12.0, 420.0).lh(16.0))
                .color(t.muted)
        }));
    if !open {
        return head;
    }
    let granted = s.set_deep.core_value("mcp_writable_settings");
    let mut list = col()
        .w_full()
        .padding(11.0)
        .gap(9.0)
        .radius(9.0)
        .fill(t.field)
        .border(1.0, t.border);
    for control in ow_core::mcp_preferences::CONTROLS.iter() {
        let key = control.key.as_str();
        let on = granted
            .get(key)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or_default();
        list = list.child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .child(
                    text(control.label.clone())
                        .font(font(13.0, 450.0).lh(18.0))
                        .color(if reads { t.text } else { t.faint })
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(small_switch(
                    t,
                    format!("set-mcp-write-{key}"),
                    control.label.clone(),
                    on,
                    move |s, _| {
                        let change = json!({ key: !on });
                        // Only this one is sent, so a permission removed elsewhere stays removed.
                        if let Some(b) = s.backend.clone() {
                            b.patch_core(serde_json::Map::from_iter([(
                                "mcp_writable_settings".to_owned(),
                                change,
                            )]));
                        } else {
                            s.save_core("mcp_writable_settings", change);
                        }
                    },
                )),
        );
    }
    col().w_full().gap(8.0).child(head).child(list)
}
