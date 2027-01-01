//! The entry reader opened from History: what is known about a recording, its text, a reading view
//! with Find, zoom and saving, and its title and notes.

use super::history_panel::{chip, file_size, kind_words, model_name, reference, when};
use crate::icons;
use crate::state::{AppState, SavedRecordingAction, ToastTone};
use crate::theme::{Theme, font};
use crate::widgets::{
    DialogButton, audio_player_bar, dialog_button, fmt_duration_ms, pill_button, scroll_area,
    search_field, segment, single_line_input, window_dialog,
};
use ow_app::controller::UiHistoryEntry;
use ow_db::history::TranscriptVersion;
use rune::{El, TextEdit, Tx, col, el, row, text, text_input};

/// What the entry window shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ViewerPart {
    #[default]
    Entry,
    /// Only the text, as large as the window allows.
    Reading,
    /// The title, summary, tags and notes, to edit.
    Notes,
}

pub fn close(s: &mut AppState, _: &mut Tx) {
    s.viewing_entry = None;
    s.viewer_find_open = false;
}

#[must_use]
pub fn viewer_modal(s: &AppState, t: &Theme, entry: &UiHistoryEntry, [w, h]: [f32; 2]) -> El {
    let ((width, height), body) = match s.viewer_part {
        ViewerPart::Entry => ((720.0, 700.0), entry_view(s, t, entry)),
        ViewerPart::Reading => ((960.0, 900.0), reading_view(s, t, entry)),
        ViewerPart::Notes => ((620.0, 620.0), notes_view(s, t, entry)),
    };
    window_dialog(
        t,
        "transcript-viewer",
        "Recording",
        ((w - 48.0).min(width), (h - 48.0).min(height)),
        close,
        body.w_full().h_full().padding(20.0).gap(12.0),
    )
}

fn restyled<'a>(s: &'a AppState, entry: &UiHistoryEntry) -> Option<&'a (String, String, String)> {
    s.quick_extra
        .restyled_preview
        .as_ref()
        .filter(|(id, _, _)| *id == entry.id)
}

/// Whether there is both what was said and what AI cleanup made of it.
fn has_versions(entry: &UiHistoryEntry) -> bool {
    !entry.raw_text.trim().is_empty() && (entry.cleaned_up || entry.ai_text.is_some())
}

/// The text the window shows and copies.
fn shown_text(s: &AppState, entry: &UiHistoryEntry) -> String {
    if s.viewing_raw_tab && !entry.raw_text.is_empty() {
        entry.raw_text.clone()
    } else if let Some((_, _, words)) = restyled(s, entry) {
        words.clone()
    } else {
        entry.ai_text.as_ref().unwrap_or(&entry.text).clone()
    }
}

fn header(s: &AppState, t: &Theme, entry: &UiHistoryEntry) -> El {
    let kind = kind_words(&entry.source);
    row()
        .w_full()
        .center_y()
        .gap(10.0)
        .children(entry.reference.as_ref().map(|r| reference(s, t, r)))
        .child(
            text(when(&entry.created_at, "%b %d, %Y %I:%M %p"))
                .font(font(18.0, 700.0).lh(24.0))
                .color(t.text)
                .truncate_fade()
                .grow(1.0)
                .min_w(0.0),
        )
        .children(
            (!entry.model_id.is_empty())
                .then(|| chip(model_name(s, &entry.model_id), t.accent_soft, t.accent)),
        )
        .children((!kind.is_empty()).then(|| chip(kind, t.amber_text, t.amber)))
        .children(if entry.version == Some(TranscriptVersion::Original) {
            Some(chip("Original", t.muted, t.muted))
        } else if entry.cleaned_up {
            Some(chip("✦ AI cleanup", t.green_text, t.green))
        } else {
            None
        })
        .children(
            entry
                .origin_device_name
                .as_ref()
                .map(|host| chip(format!("On {host}"), t.green_text, t.green)),
        )
}

fn section(t: &Theme) -> El {
    col()
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(8.0)
        .radius(10.0)
        .fill(t.surface.alpha(0.55))
        .border(1.0, t.border)
}

fn section_title(t: &Theme, words: &str) -> El {
    text(words).font(font(12.0, 700.0).lh(16.0)).color(t.text)
}

fn details(s: &AppState, t: &Theme, entry: &UiHistoryEntry) -> Option<El> {
    let mut facts = Vec::new();
    if !entry.title.trim().is_empty() {
        facts.push(("Title", entry.title.trim().to_owned()));
    }
    if entry.duration_ms > 0 {
        facts.push(("Audio duration", fmt_duration_ms(entry.duration_ms)));
    }
    if let Some(info) = &entry.details {
        if let Some(ms) = info.transcription_ms {
            facts.push(("Transcription time", format!("{:.1}s", ms as f64 / 1000.0)));
        }
        if let Some(bytes) = info.file_size_bytes {
            facts.push(("File size", file_size(bytes)));
        }
        let cleanup: Vec<_> = [
            &info.cleanup_provider,
            &info.cleanup_model,
            &info.cleanup_level,
        ]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect();
        if !cleanup.is_empty() {
            facts.push(("AI cleanup", cleanup.join(" · ")));
        }
    }
    if !entry.model_id.is_empty() {
        facts.push(("Model", model_name(s, &entry.model_id)));
    }
    if let Some(app) = entry.app_context.as_ref().filter(|a| !a.trim().is_empty()) {
        facts.push(("App", app.trim().to_owned()));
    }
    if facts.is_empty() {
        return None;
    }
    let caption_width = if facts.iter().any(|(name, _)| name.len() > 10) {
        104.0
    } else {
        47.0
    };
    Some(
        section(t)
            .key("viewer-recording-info")
            .child(section_title(t, "Details"))
            .children(facts.into_iter().map(|(name, value)| {
                row()
                    .w_full()
                    .center_y()
                    .child(
                        text(name)
                            .font(font(10.0, 600.0).lh(15.0))
                            .color(t.muted)
                            .w(caption_width)
                            .shrink_by(0.0),
                    )
                    .child(
                        text(value)
                            .font(font(11.0, 440.0).lh(15.0))
                            .color(t.body)
                            .wrap()
                            .grow(1.0)
                            .min_w(0.0)
                            .selectable(true),
                    )
            })),
    )
}

/// Original and AI, when the recording has both.
fn versions(s: &AppState, t: &Theme, entry: &UiHistoryEntry) -> Option<El> {
    has_versions(entry).then(|| {
        let raw = s.viewing_raw_tab;
        row()
            .w(150.0)
            .gap(6.0)
            .child(
                segment(t, "viewer-tab-raw", "Original", raw)
                    .help("What you said, before AI cleanup")
                    .on_press(|s: &mut AppState| s.viewing_raw_tab = true),
            )
            .child(
                segment(t, "viewer-tab-clean", "AI", !raw)
                    .help("The text after AI cleanup")
                    .on_press(|s: &mut AppState| s.viewing_raw_tab = false),
            )
    })
}

fn use_version(s: &AppState, t: &Theme, entry: &UiHistoryEntry) -> Option<El> {
    let stored_raw = entry.version == Some(TranscriptVersion::Original);
    let local = entry.origin_device_id.is_none();
    if !local || !has_versions(entry) || s.viewing_raw_tab == stored_raw {
        return None;
    }
    let (id, raw) = (entry.id.clone(), s.viewing_raw_tab);
    Some(
        pill_button(t, "viewer-use-version", "Use this version", None, false)
            .h(28.0)
            .help("Show this version in History, search and exports")
            .on_press(move |s: &mut AppState| {
                let version = if raw {
                    TranscriptVersion::Original
                } else {
                    TranscriptVersion::Ai
                };
                crate::menus::use_version(s, &id, version);
            }),
    )
}

fn entry_view(s: &AppState, t: &Theme, entry: &UiHistoryEntry) -> El {
    let failed = entry.source == "failed_recording";
    let shown = if failed {
        if entry.audio_path.is_some() {
            "The audio is saved. Retry to transcribe it with the currently selected speech engine."
                .to_owned()
        } else {
            "The saved audio is no longer available.".to_owned()
        }
    } else {
        shown_text(s, entry)
    };
    let words = scroll_area(
        "viewer-scroll",
        text(shown)
            .font(font(14.0, 430.0).lh(21.0))
            .color(t.text)
            .wrap()
            .w_full()
            .selectable(true)
            .px(18.0)
            .py(16.0),
    );
    let transcript = section(t)
        .grow(1.0)
        .min_h(150.0)
        .child(
            row()
                .w_full()
                .min_h(20.0)
                .center_y()
                .gap(8.0)
                .child(section_title(t, "Transcript").grow(1.0))
                .children(use_version(s, t, entry))
                .children(versions(s, t, entry)),
        )
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .radius(10.0)
                .clip_rounded(10.0)
                .fill(t.surface)
                .border(1.0, t.border_strong)
                .child(words),
        )
        .children(restyle_row(s, t, entry))
        .children(entry.audio_path.clone().map(|path| {
            audio_player_bar(
                s,
                t,
                "viewer-audio",
                path,
                entry.duration_ms,
                Some("Recording".into()),
            )
        }));

    col()
        .child(header(s, t, entry))
        .children(details(s, t, entry))
        .child(transcript)
        .children(linked_references(s, t, entry))
        .child(actions(s, t, entry, failed))
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(delete_button(t, entry))
                .child(
                    dialog_button(t, "viewer-close", "Close", DialogButton::Close).on_press(close),
                ),
        )
}

fn actions(s: &AppState, t: &Theme, entry: &UiHistoryEntry, failed: bool) -> El {
    let neutral =
        |key: &'static str, words: &'static str| dialog_button(t, key, words, DialogButton::Plain);
    let copy_key = format!("viewer-copy-{}", entry.id);
    let copied = |key: &str| s.copied_key.as_ref().is_some_and(|(k, _)| k == key);
    let payload = shown_text(s, entry);
    let raw = entry.raw_text.clone();
    let has_audio = entry.audio_path.is_some();
    let mut bar = row().key("viewer-actions").w_full().flex_wrap().gap(8.0);
    if !failed {
        let words = if copied(&copy_key) { "Copied" } else { "Copy" };
        bar = bar.child(
            dialog_button(t, "viewer-copy-btn", words, DialogButton::Primary).on_press(
                move |s: &mut AppState, tx: &mut Tx| {
                    s.copy_text(copy_key.clone(), payload.clone(), tx);
                },
            ),
        );
        if has_versions(entry) {
            let words = if copied("viewer-copy-raw") {
                "Copied"
            } else {
                "Copy Original"
            };
            bar = bar.child(
                neutral("viewer-copy-raw-btn", words)
                    .help("Copy what you said, before AI cleanup")
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.copy_text("viewer-copy-raw", raw.clone(), tx);
                    }),
            );
        }
        bar = bar.child(
            neutral("viewer-reader-btn", "Open in reader")
                .help("Read it larger, with Find, zoom and saving to a file")
                .on_press(|s: &mut AppState| s.viewer_part = ViewerPart::Reading),
        );
    }
    if has_audio && s.retry_batch.is_none() {
        let (id, scope) = (entry.id.clone(), entry.origin_device_id.clone());
        let words = if failed {
            "Retry transcription"
        } else {
            "Transcribe Again"
        };
        bar = bar.child(
            dialog_button(t, "viewer-retry-btn", words, DialogButton::Warning)
                .help("Run transcription again using the current AI cleanup setting")
                .on_press(move |s: &mut AppState| {
                    let action = if failed {
                        SavedRecordingAction::Retry { queued: false }
                    } else {
                        SavedRecordingAction::Transcribe {
                            scope: scope.clone(),
                        }
                    };
                    s.review_saved_recording(id.clone(), action);
                }),
        );
    }
    if entry.origin_device_id.is_none() {
        let noted = !s.editing_notes.text.trim().is_empty()
            || !s.editing_summary.text.trim().is_empty()
            || !entry.tags.is_empty();
        bar = bar.child(
            neutral(
                "viewer-notes-btn",
                if noted {
                    "✦ Agent Notes"
                } else {
                    "Agent Notes"
                },
            )
            .on_press(|s: &mut AppState| s.viewer_part = ViewerPart::Notes),
        );
    }
    bar
}

fn delete_button(t: &Theme, entry: &UiHistoryEntry) -> El {
    let entry = entry.clone();
    let has_audio = entry.audio_path.is_some();
    let optional_audio = has_audio && entry.origin_device_id.is_none();
    dialog_button(t, "viewer-del-btn", "Delete", DialogButton::Delete).on_press(
        move |s: &mut AppState, tx: &mut Tx| {
            if !s.asks_before_deleting_entry(&entry) {
                s.delete_history_entry(&entry.id, false, false, tx);
                return;
            }
            s.confirm_dialog = Some(crate::state::ConfirmDialogState {
                title: "Delete recording?".into(),
                message: if optional_audio || !has_audio {
                    "This permanently removes the transcript from History.".into()
                } else {
                    "This permanently removes the transcript and its audio.".into()
                },
                confirm_label: "Delete Recording".into(),
                danger: true,
                action: crate::state::ConfirmAction::DeleteHistoryEntry {
                    id: entry.id.clone(),
                    delete_audio: optional_audio.then_some(false),
                    failed_only: false,
                },
            });
        },
    )
}

/// Try the dictation again in one of the cleanup profiles' styles.
fn restyle_row(s: &AppState, t: &Theme, entry: &UiHistoryEntry) -> Option<El> {
    let offered = entry.origin_device_id.is_none()
        && entry.source == "dictation"
        && !entry.raw_text.trim().is_empty()
        && !s.profiles.is_empty();
    if !offered {
        return None;
    }
    let now = restyled(s, entry).map(|(_, name, _)| name.as_str());
    let label = if s.quick_extra.restyle_busy {
        "Restyling…"
    } else {
        "Restyle as"
    };
    Some(
        row()
            .key("viewer-restyle")
            .w_full()
            .gap(6.0)
            .center_y()
            .flex_wrap()
            .child(text(label).font(font(11.0, 600.0).lh(15.0)).color(t.muted))
            .children(s.profiles.iter().take(6).map(|p| {
                let (entry_id, id, name) = (entry.id.clone(), p.id.clone(), p.name.clone());
                segment(
                    t,
                    format!("viewer-restyle-{}", p.id),
                    &p.name,
                    now == Some(p.name.as_str()),
                )
                .grow(0.0)
                .px(9.0)
                .border(1.0, t.border_strong)
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        s.quick_extra.restyle_busy = true;
                        b.restyle_dictation(entry_id.clone(), id.clone(), name.clone());
                    }
                })
            })),
    )
}

/// Links that notes or an agent attached to this recording.
fn linked_references(s: &AppState, t: &Theme, entry: &UiHistoryEntry) -> Option<El> {
    let refs = &s.viewer_annotation.as_ref()?.external_refs;
    if refs.is_empty() {
        return None;
    }
    Some(
        row()
            .key("viewer-ext-refs")
            .w_full()
            .gap(6.0)
            .flex_wrap()
            .children(refs.iter().enumerate().map(|(i, link)| {
                let label = link
                    .label
                    .as_deref()
                    .filter(|l| !l.trim().is_empty())
                    .unwrap_or(&link.system)
                    .to_owned();
                let (url, id) = (link.url.clone(), entry.id.clone());
                pill_button(
                    t,
                    format!("viewer-extref-{i}"),
                    label,
                    Some(&icons::EXTERNAL_LINK),
                    false,
                )
                .h(26.0)
                .px(8.0)
                .on_press(move |s: &mut AppState| {
                    if let (Some(url), Some(b)) = (url.clone(), s.backend.clone()) {
                        b.open_record_reference(
                            ow_db::refs::RecordKind::Transcription,
                            id.clone(),
                            url,
                        );
                    }
                })
            })),
    )
}

fn back_button(t: &Theme) -> El {
    pill_button(t, "viewer-back", "Back", Some(&icons::CHEVRON_LEFT), false).on_press(
        |s: &mut AppState| {
            s.viewer_part = ViewerPart::Entry;
            s.viewer_find_open = false;
        },
    )
}

/// A file name made from the title, or from the entry's id.
fn file_stem(entry: &UiHistoryEntry) -> String {
    let words: String = entry
        .title
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(48)
        .collect();
    match words.trim_matches('_') {
        "" => format!("transcript_{}", entry.id),
        stem => stem.to_owned(),
    }
}

fn save_button(
    t: &Theme,
    key: &'static str,
    label: &'static str,
    extension: &'static str,
    stem: &str,
    content: String,
) -> El {
    let stem = stem.to_owned();
    pill_button(t, key, label, None, false)
        .px(10.0)
        .help(format!("Save as a .{extension} file"))
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if let Some(b) = s.backend.clone() {
                b.save_single_document_to_disk(stem.clone(), extension.into(), content.clone());
            } else {
                tx.copy(content.clone());
                s.toast(format!("Copied {label} (demo mode)"), ToastTone::Info, tx);
            }
        })
}

fn html_page(title: &str, body: &str) -> String {
    let escape = |words: &str| {
        words
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let title = escape(title);
    let body = escape(body).replace('\n', "<br>");
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title></head><body style=\"max-width:720px;margin:2rem auto;font-family:system-ui,sans-serif;line-height:1.6\"><h1>{title}</h1><p>{body}</p></body></html>"
    )
}

fn reading_view(s: &AppState, t: &Theme, entry: &UiHistoryEntry) -> El {
    let shown = shown_text(s, entry);
    let zoom = s.viewer_zoom_pct.clamp(85, 175);
    let size = 14.5 * f32::from(zoom) / 100.0;
    let minutes = (entry.word_count.max(1) + 209) / 210;
    let stem = file_stem(entry);
    let title = &entry.title;
    let quiet = |words: String| {
        text(words)
            .font(font(12.0, 440.0).lh(16.0))
            .color(t.muted)
            .nowrap()
    };
    let toolbar = row()
        .key("viewer-reader-toolbar")
        .w_full()
        .flex_wrap()
        .center_y()
        .gap(8.0)
        .child(back_button(t))
        .child(
            pill_button(
                t,
                "viewer-find-toggle",
                "Find",
                Some(&icons::SEARCH),
                s.viewer_find_open,
            )
            .help("Find in transcript (Ctrl+F)")
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.viewer_find_open = !s.viewer_find_open;
                if s.viewer_find_open {
                    tx.focus_when_shown_and_reveal("viewer-find-input", true);
                }
            }),
        )
        .child(
            pill_button(t, "viewer-zoom-out", "−", None, false)
                .px(10.0)
                .help("Decrease text size")
                .on_press(|s: &mut AppState| {
                    s.viewer_zoom_pct = s.viewer_zoom_pct.saturating_sub(15).max(85);
                }),
        )
        .child(quiet(format!("{zoom}%")))
        .child(
            pill_button(t, "viewer-zoom-in", "+", None, false)
                .px(10.0)
                .help("Increase text size")
                .on_press(|s: &mut AppState| {
                    s.viewer_zoom_pct = (s.viewer_zoom_pct + 15).min(175);
                }),
        )
        .child(
            pill_button(
                t,
                "viewer-width-toggle",
                if s.viewer_wide { "Wide" } else { "Readable" },
                None,
                false,
            )
            .on_press(|s: &mut AppState| s.viewer_wide = !s.viewer_wide),
        )
        .children(versions(s, t, entry))
        .child(el().grow(1.0))
        .child(quiet(format!(
            "{} words · {minutes} min read",
            entry.word_count
        )))
        .child(save_button(
            t,
            "viewer-save-md",
            "Markdown",
            "md",
            &stem,
            format!("# {title}\n\n{shown}\n"),
        ))
        .child(save_button(
            t,
            "viewer-save-txt",
            "Text",
            "txt",
            &stem,
            shown.clone(),
        ))
        .child(save_button(
            t,
            "viewer-save-html",
            "HTML",
            "html",
            &stem,
            html_page(title, &shown),
        ));

    let find = s.viewer_find_open.then(|| {
        let query = s.viewer_find_query.text.trim().to_ascii_lowercase();
        let hits = if query.is_empty() {
            0
        } else {
            shown.to_ascii_lowercase().matches(&query).count()
        };
        row()
            .key("viewer-find-bar")
            .w_full()
            .gap(10.0)
            .center_y()
            .child(
                search_field(
                    t,
                    "viewer-find-input",
                    "Find in transcript…",
                    &s.viewer_find_query,
                    |s| &mut s.viewer_find_query,
                    Some(|s, _| s.viewer_find_query = TextEdit::new("")),
                )
                .grow(1.0),
            )
            .child(quiet(match hits {
                _ if query.is_empty() => "Type to search".into(),
                1 => "1 match".into(),
                n => format!("{n} matches"),
            }))
    });
    let page = col().w_full().items_center().px(24.0).py(24.0).child(
        col()
            .w_full()
            .max_w(if s.viewer_wide { 1200.0 } else { 660.0 })
            .gap(14.0)
            .children((!title.trim().is_empty()).then(|| {
                text(title.clone())
                    .font(font(size * 1.5, 700.0).lh(size * 2.0))
                    .color(t.text)
                    .wrap()
                    .w_full()
            }))
            .child(
                text(shown)
                    .font(font(size, 430.0).lh(size * 1.58))
                    .color(t.text)
                    .wrap()
                    .w_full()
                    .selectable(true),
            ),
    );
    col().child(toolbar).children(find).child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .radius(10.0)
            .clip_rounded(10.0)
            .fill(t.surface.alpha(0.55))
            .border(1.0, t.border)
            .child(scroll_area("viewer-scroll", page)),
    )
}

fn notes_view(s: &AppState, t: &Theme, entry: &UiHistoryEntry) -> El {
    let label = |words: &str| text(words).font(font(11.0, 650.0).lh(15.0)).color(t.muted);
    let field = |name: &str, input: El| col().w_full().gap(6.0).child(label(name)).child(input);
    let ready = entry.origin_device_id.is_none() && matches!(s.viewer_notes_status, Some(Ok(())));
    let name = entry.reference.clone().unwrap_or_else(|| entry.id.clone());
    let copied = |key: &str| s.copied_key.as_ref().is_some_and(|(k, _)| k == key);
    let id_words = name.clone();
    let head = row()
        .w_full()
        .center_y()
        .justify_between()
        .child(
            col()
                .child(
                    text("Agent Notes")
                        .font(font(16.0, 700.0).lh(22.0))
                        .color(t.text),
                )
                .child(
                    text(format!("ID: {name}"))
                        .font(font(11.0, 440.0).lh(15.0))
                        .color(t.muted),
                ),
        )
        .child(
            pill_button(
                t,
                "viewer-copy-id",
                if copied("viewer-id") {
                    "Copied"
                } else {
                    "Copy ID"
                },
                None,
                false,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.copy_text("viewer-id", id_words.clone(), tx);
            }),
        );
    let form = if ready {
        section(t)
            .key("viewer-annotations")
            .grow(1.0)
            .min_h(0.0)
            .child(field(
                "Title",
                single_line_input(
                    t,
                    "viewer-title-edit",
                    "Recording title",
                    &s.editing_title,
                    |s| &mut s.editing_title,
                ),
            ))
            .child(field(
                "Summary",
                single_line_input(
                    t,
                    "viewer-summary-edit",
                    "Short 1–2 line summary (optional)",
                    &s.editing_summary,
                    |s| &mut s.editing_summary,
                ),
            ))
            .child(field(
                "Tags (comma-separated)",
                single_line_input(
                    t,
                    "viewer-tags-edit",
                    "e.g. project:alpha, follow-up, idea",
                    &s.editing_tags,
                    |s| &mut s.editing_tags,
                ),
            ))
            .child(label("Notes"))
            .child(
                col()
                    .w_full()
                    .grow(1.0)
                    .min_h(80.0)
                    .radius(8.0)
                    .clip_rounded(8.0)
                    .fill(t.surface)
                    .border(1.0, t.border_strong)
                    .child(scroll_area(
                        "viewer-notes-scroll",
                        text_input(&s.editing_notes, font(13.0, 420.0).lh(19.0))
                            .key("viewer-notes-edit")
                            .label("Notes")
                            .w_full()
                            .min_h(150.0)
                            .px(14.0)
                            .py(12.0)
                            .color(t.text)
                            .placeholder(
                                "Agent or personal notes, takeaways, action items, or context…",
                                t.faint,
                            )
                            .on_edit(|s: &mut AppState| &mut s.editing_notes),
                    )),
            )
    } else {
        let message = match &s.viewer_notes_status {
            Some(Err(err)) => format!("Couldn’t load notes. {err}"),
            _ => "Loading notes…".to_owned(),
        };
        section(t).grow(1.0).child(
            text(message)
                .key("viewer-annotation-status")
                .font(font(12.5, 440.0).lh(17.0))
                .color(t.muted)
                .w_full()
                .wrap(),
        )
    };
    let id = entry.id.clone();
    let foot = row()
        .w_full()
        .center_y()
        .gap(8.0)
        .child(
            pill_button(
                t,
                "viewer-copy-notes",
                if copied("viewer-notes") {
                    "Copied"
                } else {
                    "Copy Notes"
                },
                None,
                false,
            )
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.copy_text("viewer-notes", s.editing_notes.text.clone(), tx);
            }),
        )
        .child(el().grow(1.0))
        .child(
            dialog_button(t, "viewer-back", "Close", DialogButton::Close)
                .on_press(|s: &mut AppState| s.viewer_part = ViewerPart::Entry),
        )
        .children(ready.then(|| {
            dialog_button(t, "viewer-save-btn", "Save", DialogButton::Primary).on_press(
                move |s: &mut AppState| {
                    let words = |edit: &TextEdit| edit.text.trim().to_owned();
                    let tags = s
                        .editing_tags
                        .text
                        .split(',')
                        .map(|tag| tag.trim().to_owned())
                        .filter(|tag| !tag.is_empty())
                        .collect();
                    if let Some(b) = s.backend.clone() {
                        b.save_history_edits(
                            id.clone(),
                            s.editing_title.text.clone(),
                            words(&s.editing_summary),
                            words(&s.editing_notes),
                            tags,
                        );
                    }
                },
            )
        }));
    col().child(head).child(form).child(foot)
}
